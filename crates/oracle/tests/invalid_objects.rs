use database::{Command, Engine, Event, Profile, TlsMode};
use dbear_oracle::{
    Session,
    invalid::{CompileStatus, Output, Request, compile_definition, run, run_with_progress},
};
use std::{env, sync::mpsc, time::Duration};

#[test]
#[ignore = "requires a disposable Oracle account with CREATE PROCEDURE, TABLE, TRIGGER and VIEW"]
fn list_compile_and_open_the_exact_diagnostic() {
    let profile = Profile {
        engine: Engine::Oracle,
        host: env::var("ORACLE_HOST").unwrap(),
        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
        database: env::var("ORACLE_SERVICE").unwrap(),
        user: env::var("ORACLE_USER").unwrap(),
        oracle_legacy: env::var_os("DBEAR_TEST_OCI").is_some(),
        oracle_client_dir: env::var("DBEAR_TEST_OCI").unwrap_or_default(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert!(matches!(
        profile.host.as_str(),
        "127.0.0.1" | "localhost" | "::1"
    ));
    let password = env::var("ORACLE_PASSWORD").unwrap();
    let (wake, events) = mpsc::channel();
    let session = Session::connect(profile.clone(), password.clone(), move || {
        let _ = wake.send(());
    });
    let recv = || {
        events.recv_timeout(Duration::from_secs(45)).unwrap();
        session.try_recv().unwrap()
    };
    assert!(matches!(recv(), Event::Connected(_)));
    let execute = |sql: String| {
        session.send(Command::Execute(sql)).unwrap();
        recv()
    };
    let work = |request| run(&profile, &password, None, request).unwrap();
    let stamp = std::process::id();
    let proc_name = format!("DBEAR_INVALID_{stamp}");
    let dep = format!("DBEAR_FIX_{stamp}");
    let table = format!("DBEAR_INV_TAB_{stamp}");
    let trigger = format!("DBEAR_INV_TRG_{stamp}");
    let view = format!("DBEAR_INV_VIEW_{stamp}");
    let replaced = format!("DBEAR_REPLACED_{stamp}");
    let _ = execute(format!(
        "CREATE PROCEDURE {proc_name} AS BEGIN DBMS_OUTPUT.PUT_LINE('ação'); {dep}; END;"
    ));
    assert!(matches!(
        execute(format!("CREATE TABLE {table} (n NUMBER)")),
        Event::Finished(_)
    ));
    let _ = execute(format!(
        "CREATE TRIGGER {trigger}\nBEFORE INSERT ON {table}\nFOR EACH ROW DISABLE WHEN (new.n > 0)\nBEGIN\n  DBEAR_UNDEFINED := 9;\nEND;"
    ));
    let _ = execute(format!(
        "CREATE FORCE VIEW {view} AS SELECT NEVER_EXISTS FROM {table}"
    ));
    let _ = execute(format!(
        "CREATE PROCEDURE {replaced} AS BEGIN DBEAR_UNDEFINED; END;"
    ));
    let Output::Listed(list) = work(Request::List) else {
        panic!()
    };
    let find = |name: &str| {
        list.iter()
            .find(|o| o.name == name && o.owner == profile.user.to_uppercase())
            .unwrap()
            .clone()
    };
    for (name, needle) in [(&proc_name, dep.as_str()), (&trigger, "DBEAR_UNDEFINED")] {
        let Output::Source(s) = work(Request::Source(find(name))) else {
            panic!()
        };
        let d = &s.errors[0];
        assert!(
            s.sql
                .contains(&format!("\"{}\".", profile.user.to_uppercase()))
        );
        let line = s.sql.lines().nth(d.line - 1).unwrap();
        assert!(
            line.chars()
                .skip(d.column - 1)
                .collect::<String>()
                .starts_with(needle),
            "{d:?}\n{}",
            s.sql
        );
    }
    let Output::Source(s) = work(Request::Source(find(&view))) else {
        panic!()
    };
    assert!(s.sql.contains(&view) && !s.errors.is_empty());
    assert!(matches!(
        execute(format!("ALTER TABLE {table} ADD NEVER_EXISTS NUMBER")),
        Event::Finished(_)
    ));
    assert!(matches!(
        execute(format!("CREATE PROCEDURE {dep} AS BEGIN NULL; END;")),
        Event::Finished(_)
    ));
    assert!(matches!(
        execute(format!("DROP PROCEDURE {replaced}")),
        Event::Finished(_)
    ));
    assert!(matches!(
        execute(format!(
            "CREATE FUNCTION {replaced} RETURN NUMBER AS BEGIN RETURN 1; END;"
        )),
        Event::Finished(_)
    ));
    assert!(matches!(
        execute("SAVEPOINT dbear_before_compile".into()),
        Event::Finished(_)
    ));
    let mut events = Vec::new();
    let Output::Recompiled {
        remaining,
        messages,
    } = run_with_progress(
        &profile,
        &password,
        None,
        Request::Recompile(vec![
            find(&trigger),
            find(&proc_name),
            find(&view),
            find(&replaced),
        ]),
        |id, status| events.push((id, status)),
    )
    .unwrap()
    else {
        panic!()
    };
    let trigger_id = find(&trigger).id;
    assert_eq!(events[0], (trigger_id, CompileStatus::Running));
    assert!(
        matches!(&events[1], (id, CompileStatus::Invalid(reason)) if *id == trigger_id && reason.contains("PLS-00201"))
    );
    for pair in events.windows(2) {
        if pair[0].1 == CompileStatus::Running {
            assert_eq!(pair[0].0, pair[1].0);
            assert_ne!(pair[1].1, CompileStatus::Running);
        }
    }
    let last = |name: &str| {
        &events
            .iter()
            .rfind(|(id, _)| *id == find(name).id)
            .unwrap()
            .1
    };
    assert_eq!(last(&proc_name), &CompileStatus::Valid);
    assert_eq!(last(&view), &CompileStatus::Valid);
    assert!(matches!(last(&trigger), CompileStatus::Invalid(_)));
    assert!(matches!(last(&replaced), CompileStatus::Unavailable(_)));
    assert!(!remaining.contains(&find(&proc_name)) && !remaining.contains(&find(&view)));
    assert!(
        remaining.contains(&find(&trigger)) && messages.iter().any(|m| m.contains("PLS-00201"))
    );
    assert!(matches!(
        execute("ROLLBACK TO dbear_before_compile".into()),
        Event::Finished(_)
    ));
    let Output::Source(s) = work(Request::Source(find(&trigger))) else {
        panic!()
    };
    let apply = |base: &str, draft: &str| {
        compile_definition(&profile, &password, None, &s.object, base, draft)
    };
    assert!(matches!(
        execute("SAVEPOINT dbear_object_editor".into()),
        Event::Finished(_)
    ));
    assert!(!apply(&s.sql, &s.sql).unwrap().valid);
    assert!(apply(&s.sql, &s.sql.replace(&trigger, "DIFFERENT_TRG")).is_err());
    assert!(apply(&s.sql, &format!("{}\n/\nDROP TABLE {table}", s.sql)).is_err());
    let bad = s
        .sql
        .replace("DBEAR_UNDEFINED := 9", "\n    DBEAR_OTHER_UNDEFINED := 10");
    let compiled = apply(&s.sql, &bad).unwrap();
    assert!(!compiled.valid);
    let diagnostic = &compiled.source.errors[0];
    let line = compiled
        .source
        .sql
        .lines()
        .nth(diagnostic.line - 1)
        .unwrap();
    assert!(
        line.chars()
            .skip(diagnostic.column - 1)
            .collect::<String>()
            .starts_with("DBEAR_OTHER_UNDEFINED")
    );
    let corrected = compiled
        .source
        .sql
        .replace("DBEAR_OTHER_UNDEFINED := 10", "NULL");
    assert!(apply(&s.sql, &corrected).unwrap_err().contains("mudou"));
    let fixed = apply(&compiled.source.sql, &corrected).unwrap();
    assert!(fixed.valid && fixed.source.errors.is_empty());
    assert!(matches!(
        execute("ROLLBACK TO dbear_object_editor".into()),
        Event::Finished(_)
    ));
    let Event::Finished(state) = execute(format!(
        "SELECT status FROM user_triggers WHERE trigger_name='{trigger}'"
    )) else {
        panic!()
    };
    assert_eq!(state.sets[0].rows[0][0].as_deref(), Some("DISABLED"));
    for stmt in [
        format!("DROP VIEW {view}"),
        format!("DROP TABLE {table} PURGE"),
        format!("DROP PROCEDURE {proc_name}"),
        format!("DROP PROCEDURE {dep}"),
        format!("DROP FUNCTION {replaced}"),
    ] {
        assert!(matches!(execute(stmt), Event::Finished(_)));
    }
}
