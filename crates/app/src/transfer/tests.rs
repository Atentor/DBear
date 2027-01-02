use super::*;
use database::TlsMode;
use std::env;

fn wait(app: &mut App) {
    let start = Instant::now();
    loop {
        app.poll();
        assert!(app.notice.is_none(), "{:?}", app.notice);
        if app.connections[0].live.as_ref().is_some_and(|l| !l.busy())
            && app.tabs.iter().all(|t| !t.running() && t.saving.is_none())
        {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(45));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn query(app: &mut App, sql: String, script: bool) -> &QueryResult {
    app.new_tab(None, sql, Some(0));
    app.execute(script);
    if let Some(Dialog::ConfirmWrite {
        tab,
        connection,
        sql,
        script,
        ..
    }) = app.dialog.take()
    {
        // Only acknowledge named fixture changes in these exclusive DBs.
        let table = format!("public.dbear_resume_{}", std::process::id());
        let mysql = format!("dbear_mysql_resume_{}", std::process::id());
        assert!(
            sql == format!("DROP TABLE {table}")
                || sql == format!("DROP TABLE {mysql}")
                || sql == format!("DROP TABLE dbo.dbear_mssql_resume_{}", std::process::id())
                || sql.starts_with(&format!("CREATE TABLE {mysql}("))
                || sql
                    == format!(
                        "CREATE TABLE DBEAR_RESTORE_{} (id NUMBER, city VARCHAR2(10), note VARCHAR2(20),PRIMARY KEY(id,city))",
                        std::process::id()
                    )
                || sql
                    == format!(
                        "INSERT INTO DBEAR_RESTORE_{} SELECT LEVEL, 'a', 'old' FROM dual CONNECT BY LEVEL <= 1200",
                        std::process::id()
                    )
                || sql == "COMMIT"
                || sql == format!("DROP TABLE DBEAR_RESTORE_{} PURGE", std::process::id())
                || sql.starts_with(&format!("ALTER TABLE {table} DROP CONSTRAINT "))
        );
        app.execute_checked(script, Some((tab, connection, &sql)));
    }
    wait(app);
    match &app.tab().unwrap().output {
        Output::Finished(result) => result,
        Output::Error(e) => panic!("{e}"),
        _ => panic!("missing result"),
    }
}

fn postgres() -> App {
    let var = |k| env::var(k).unwrap();
    let profile = Profile {
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
    wait(&mut app);
    app
}

#[test]
fn mssql_import_does_not_duplicate_data_across_case_sensitive_columns() {
    let destination = ["Id", "ID", "name"].map(|name| database::GridColumn {
        name: name.into(),
        attnum: 1,
        key: false,
        generated: false,
        defaulted: false,
        nullable: true,
        data_type: "int".into(),
    });
    let source = ["ID".to_owned(), "NAME".to_owned()];
    assert_eq!(mapped_source("ID", &source, &destination), Some(0));
    assert_eq!(mapped_source("Id", &source, &destination), None);
    assert_eq!(mapped_source("name", &source, &destination), Some(1));
    assert_eq!(
        mapped_source("name", &["Name".into(), "NAME".into()], &destination),
        None
    );
}

#[test]
#[ignore = "Requires DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD on a disposable loopback SQL Server"]
fn mssql_csv_resume_composite_key_and_save() {
    let profile = Profile {
        engine: database::Engine::SqlServer,
        host: "127.0.0.1".into(),
        user: "sa".into(),
        port: env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
        database: "dbear".into(),
        tls: TlsMode::Require,
        ..Default::default()
    };
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(
        profile,
        env::var("DBEAR_MSSQL_PASSWORD").unwrap(),
        || {},
    ));
    wait(&mut app);
    let table = format!("dbo.dbear_mssql_resume_{}", std::process::id());
    query(&mut app, format!(
        "CREATE TABLE {table}(id int NOT NULL,city nvarchar(32) COLLATE Latin1_General_100_CI_AS NOT NULL,note nvarchar(200),PRIMARY KEY(id,city));
         GO
         INSERT INTO {table} VALUES(1,N'Curitiba',N'old');"), true);
    let select = format!("SELECT note,id,city FROM {table} ORDER BY id");
    let result = query(&mut app, select.clone(), false);
    assert!(
        result.grid.as_ref().is_some_and(Result::is_ok),
        "{:?}",
        result.grid
    );
    let csv = "id,city,note\n01,Curitiba,old\n2,Belém,D'Ávila\n";
    // A non-binary collation recognizes both inputs as the same physical
    // row. It is unsafe to offer the second spelling as a missing key.
    let ambiguous = "id,city,note\n1,Curitiba,old\n1,CURITIBA,old\n";
    assert!(matches!(try_resume(&mut app, ambiguous, &[1, 2]), Err(e) if e.contains("collation")));
    let checked = check_resume(&mut app, csv, &[1, 2]);
    assert_eq!(checked.reconciled.as_ref().unwrap().present, 1);
    assert_eq!(checked.records, [2]);
    let tab = app.tab_mut().unwrap();
    let Output::Finished(result) = &mut tab.output else {
        panic!("missing target")
    };
    tab.grid
        .stage_import(
            &mut result.sets[0],
            result.grid.as_ref().unwrap().as_ref().unwrap(),
            checked.rows,
        )
        .unwrap();
    tab.saving = Some(Saving::Waiting);
    wait(&mut app);
    assert!(!app.tab().unwrap().grid.dirty());
    let rows = &query(&mut app, select, false).sets[0].rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1][0].as_deref(), Some("D'Ávila"));
    assert_eq!(rows[1][2].as_deref(), Some("Belém"));
    assert!(check_resume(&mut app, csv, &[1, 2]).rows.is_empty());
    query(&mut app, format!("DROP TABLE {table}"), false);
}

#[test]
#[ignore = "Requires DBEAR_MYSQL_PORT and DBEAR_MYSQL_PASSWORD on a disposable server"]
fn mysql_csv_resume_composite_key_and_save() {
    let profile = Profile {
        engine: database::Engine::MySql,
        host: "127.0.0.1".into(),
        user: "root".into(),
        port: env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap(),
        database: "dbear".into(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(
        profile,
        env::var("DBEAR_MYSQL_PASSWORD").unwrap(),
        || {},
    ));
    wait(&mut app);
    let table = format!("dbear_mysql_resume_{}", std::process::id());
    query(
        &mut app,
        format!(
            "CREATE TABLE {table}(id INT UNSIGNED, city VARCHAR(32) CHARACTER SET latin1, note TEXT, PRIMARY KEY(id,city)); INSERT INTO {table} VALUES(1,'Curitiba','old')"
        ),
        true,
    );
    let select = format!("SELECT note,id,city FROM {table} ORDER BY id");
    query(&mut app, select.clone(), false);
    let csv = "id,city,note\n01,Curitiba,old\n2,Belém,novo\n";
    let checked = check_resume(&mut app, csv, &[1, 2]);
    assert_eq!(checked.reconciled.as_ref().unwrap().present, 1);
    assert_eq!(checked.records, [2]);
    let tab = app.tab_mut().unwrap();
    let Output::Finished(result) = &mut tab.output else {
        panic!("missing target")
    };
    tab.grid
        .stage_import(
            &mut result.sets[0],
            result.grid.as_ref().unwrap().as_ref().unwrap(),
            checked.rows,
        )
        .unwrap();
    tab.saving = Some(Saving::Waiting);
    wait(&mut app);
    assert!(!app.tab().unwrap().grid.dirty());
    let rows = &query(&mut app, select, false).sets[0].rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1][2].as_deref(), Some("Belém"));
    assert!(check_resume(&mut app, csv, &[1, 2]).rows.is_empty());
    query(&mut app, format!("DROP TABLE {table}"), false);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_stage_validate_save_and_reconcile() {
    let mut app = postgres();
    let table = format!("public.dbear_transfer_{}", std::process::id());
    query(
        &mut app,
        format!(
            "BEGIN; CREATE TABLE {table} (id integer PRIMARY KEY, note text, amount numeric(24,4), extra text NOT NULL DEFAULT 'ok')"
        ),
        true,
    );
    let select = format!("SELECT * FROM {table} ORDER BY id");
    let empty = query(&mut app, select.clone(), false);
    assert!(empty.sets[0].rows.is_empty());
    assert!(
        empty.grid.as_ref().is_some_and(Result::is_ok),
        "{:?}",
        empty.grid
    );
    assert!(app.can_transfer());
    app.begin_transfer();
    let Some(Dialog::Transfer(mut form)) = app.dialog.take() else {
        panic!("missing form")
    };
    let bytes =
        b"amount;NOTE;id\r\n12345678901234567890.0009;\"\";1\r\n3.10;;2\r\n3.10;bad;abc\r\n";
    let batch = input::read(
        &bytes[..],
        TransferFormat::Semicolon,
        true,
        1,
        1000,
        &AtomicBool::new(false),
    )
    .unwrap();
    form.prepare(batch);
    assert_eq!(form.mapping, vec![Some(2), Some(1), Some(0), None]);
    form.validate().unwrap();
    let checked = form.checked.unwrap();
    assert_eq!(checked.rows.len(), 2);
    assert_eq!(checked.rejected.len(), 1);
    assert!(checked.rejected[0].contains("Registro 3"));
    assert!(!checked.skip);
    let tab = app.tab_mut().unwrap();
    let Output::Finished(result) = &mut tab.output else {
        panic!("missing target")
    };
    tab.grid
        .stage_import(&mut result.sets[0], &form.target, checked.rows)
        .unwrap();
    assert!(tab.grid.dirty());
    assert_eq!(
        tab.grid
            .batch(&result.sets[0], &form.target)
            .unwrap()
            .changes
            .len(),
        2
    );
    // Simulate the same explicit save confirmation used by the grid.
    tab.saving = Some(Saving::Waiting);
    wait(&mut app);
    assert!(!app.tab().unwrap().grid.dirty());
    let r = query(&mut app, select, false);
    let rows = &r.sets[0].rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][1].as_deref(), Some(""));
    assert_eq!(rows[1][1], None);
    assert_eq!(rows[0][2].as_deref(), Some("12345678901234567890.0009"));
    assert_eq!(rows[1][3].as_deref(), Some("ok"));
    query(&mut app, "ROLLBACK".into(), false);
}

fn check_resume(app: &mut App, data: &str, keys: &[usize]) -> Checked {
    try_resume(app, data, keys).unwrap()
}

fn try_resume(app: &mut App, data: &str, keys: &[usize]) -> Result<Checked, String> {
    app.begin_transfer();
    let Some(Dialog::Transfer(mut form)) = app.dialog.take() else {
        panic!("missing form")
    };
    assert_eq!(form.primary, keys);
    form.prepare(
        input::read(
            data.as_bytes(),
            TransferFormat::Csv,
            true,
            1,
            5000,
            &AtomicBool::new(false),
        )
        .unwrap(),
    );
    form.resume = true;
    form.validate_for(&app.connections[0], &egui::Context::default())
        .unwrap();
    let start = Instant::now();
    while form.checking.is_some() {
        assert!(start.elapsed() < Duration::from_secs(45));
        form.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    form.checked
        .take()
        .ok_or_else(|| form.error.expect("missing reconciliation result"))
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_resume_simple_and_composite_primary_keys() {
    let mut app = postgres();
    let table = format!("public.dbear_resume_{}", std::process::id());
    query(
        &mut app,
        format!(
            "CREATE TABLE {table} (id int PRIMARY KEY, city text NOT NULL, note text); INSERT INTO {table} SELECT n, 'a','old' FROM generate_series(1,1200) n"
        ),
        true,
    );
    query(&mut app, format!("SELECT * FROM {table} WHERE 1=0"), false);
    let mut csv = String::from("id,note,city\n");
    for id in 1..=1200 {
        csv.push_str(&format!("{id},old,a\n"));
    }
    let checked = check_resume(&mut app, &csv, &[0]);
    assert!(checked.rows.is_empty());
    assert_eq!(checked.reconciled.unwrap().present, 1200);
    query(
        &mut app,
        format!(
            "ALTER TABLE {table} DROP CONSTRAINT dbear_resume_{}_pkey, ADD PRIMARY KEY(city,id)",
            std::process::id()
        ),
        false,
    );
    let select = format!("SELECT note,id,city FROM {table} WHERE id=1 ORDER BY city");
    query(&mut app, select.clone(), false);
    let csv = "id,city,note\n01,a,old\n1,b,new\n02,a,changed\n03,b,duplicate\n3,b,duplicate\n";
    let mut checked = check_resume(&mut app, csv, &[1, 2]);
    let report = checked.reconciled.as_ref().unwrap();
    assert_eq!(
        (report.present, report.divergent, report.duplicate),
        (1, 1, 2)
    );
    assert_eq!(checked.records, vec![2]);
    assert!(!checked.can_stage());
    checked.skip = true;
    assert!(checked.can_stage());
    let tab = app.tab_mut().unwrap();
    let Output::Finished(result) = &mut tab.output else {
        panic!("missing target")
    };
    let target = result.grid.as_ref().unwrap().as_ref().unwrap();
    tab.grid
        .stage_import(&mut result.sets[0], target, checked.rows)
        .unwrap();
    tab.saving = Some(Saving::Waiting);
    wait(&mut app);
    assert!(!app.tab().unwrap().grid.dirty());
    let rows = &query(&mut app, select, false).sets[0].rows;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0].as_deref(), Some("old"));
    assert_eq!(rows[1][0].as_deref(), Some("new"));
    let checked = check_resume(&mut app, csv, &[1, 2]);
    assert!(checked.rows.is_empty());
    assert_eq!(checked.reconciled.unwrap().present, 2);
    query(&mut app, format!("DROP TABLE {table}"), false);
}

#[test]
#[ignore = "Requires a disposable loopback Oracle PDB with ORACLE_* variables"]
fn oracle_resume_composite_key() {
    let var = |k| env::var(k).unwrap();
    let profile = Profile {
        engine: database::Engine::Oracle,
        host: var("ORACLE_HOST"),
        port: var("ORACLE_PORT").parse().unwrap(),
        database: var("ORACLE_SERVICE"),
        user: var("ORACLE_USER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(profile, var("ORACLE_PASSWORD"), || {}));
    wait(&mut app);
    let table = format!("DBEAR_RESTORE_{}", std::process::id());
    query(
        &mut app,
        format!(
            "CREATE TABLE {table} (id NUMBER, city VARCHAR2(10), note VARCHAR2(20),PRIMARY KEY(id,city))"
        ),
        false,
    );
    query(
        &mut app,
        format!("INSERT INTO {table} SELECT LEVEL, 'a', 'old' FROM dual CONNECT BY LEVEL <= 1200"),
        false,
    );
    query(&mut app, "COMMIT".into(), false);
    query(&mut app, format!("SELECT * FROM {table} WHERE id=1"), false);
    let csv = "ID,CITY,NOTE\n1200,a,old\n1,b,new\n02,a,changed\n03,b,duplicate\n3,b,duplicate\n";
    let checked = check_resume(&mut app, csv, &[0, 1]);
    let report = checked.reconciled.unwrap();
    assert_eq!(
        (report.present, report.divergent, report.duplicate),
        (1, 1, 2)
    );
    assert_eq!(checked.records, vec![2]);
    query(&mut app, format!("DROP TABLE {table} PURGE"), false);
}
