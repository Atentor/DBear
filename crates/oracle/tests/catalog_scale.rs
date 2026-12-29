//! scripts/test-oracle.ps1 -CatalogScale provisions an isolated database.
//! Add -LegacyClient <directory> to run the same workload against XE 11g.
use database::{
    Catalog, CatalogScope as Scope, Command, DatabaseProvider, DatabaseSession, DbObject, Engine,
    Event, ObjectKind as Kind, Profile, QueryResult, SessionPurpose, TlsMode,
};
use std::{
    env,
    sync::mpsc,
    time::{Duration, Instant},
};

struct Db(Box<dyn DatabaseSession>, mpsc::Receiver<()>);

impl Db {
    fn open(purpose: SessionPurpose) -> Self {
        Self::scoped(purpose, "")
    }
    fn scoped(purpose: SessionPurpose, schema: &str) -> Self {
        assert_eq!(env::var("ORACLE_HOST").as_deref(), Ok("127.0.0.1"));
        assert_eq!(env::var("ORACLE_USER").as_deref(), Ok("DBEAR"));
        let client = env::var("DBEAR_TEST_OCI").ok();
        let profile = Profile {
            engine: Engine::Oracle,
            schema: schema.into(),
            oracle_legacy: client.is_some(),
            oracle_client_dir: client.unwrap_or_default(),
            host: "127.0.0.1".into(),
            port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
            database: env::var("ORACLE_SERVICE").unwrap(),
            user: "DBEAR".into(),
            tls: TlsMode::Disable,
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let session = dbear_oracle::Provider.open(
            profile,
            env::var("ORACLE_PASSWORD").unwrap(),
            purpose,
            Box::new(move || {
                let _ = tx.send(());
            }),
        );
        let db = Self(session, rx);
        match db.next() {
            Event::Connected(info) => {
                println!("Oracle {} login {:?}", info.version, info.connect_elapsed)
            }
            event => panic!("login: {event:?}"),
        }
        db
    }

    fn next(&self) -> Event {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(event) = self.0.try_recv() {
                return event;
            }
            self.1
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
        }
    }

    fn load(&self, scope: Scope) -> Catalog {
        let start = Instant::now();
        self.0.send(Command::LoadMetadata(scope.clone())).unwrap();
        let event = self.next();
        println!("{scope:?} {:?}", start.elapsed());
        match event {
            Event::Catalog(catalog) => catalog,
            other => panic!("{scope:?}: {other:?}"),
        }
    }

    fn wait_for_query(&self, label: &str) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.operation_status()
                && status.can_cancel
                && status.message.contains(label)
            {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "missing {label}");
            assert!(
                self.0.try_recv().is_none(),
                "operation ended before {label}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn sql(&self, sql: &str) -> QueryResult {
        self.0.send(Command::GridQuery(sql.into())).unwrap();
        match self.next() {
            Event::Finished(result) => result,
            other => panic!("{sql}: {other:?}"),
        }
    }
}

fn objects<'a>(catalog: &'a Catalog, owner: &str) -> &'a [DbObject] {
    &catalog
        .schemas
        .iter()
        .find(|s| s.name == owner)
        .unwrap()
        .objects
}

fn table(owner: &str, catalog: &Catalog, name: &str) -> Scope {
    let row = objects(catalog, owner)
        .iter()
        .find(|o| o.kind == Kind::Table && o.name == name)
        .unwrap();
    Scope::Object(owner.into(), Kind::Table, row.oid, name.into())
}

#[test]
#[ignore = "Requires scripts/test-oracle.ps1 -CatalogScale"]
fn oracle_catalog_scale() {
    let editor = Db::open(SessionPurpose::Editor);
    let reader = Db::open(SessionPurpose::Catalog(None));
    assert!(
        reader
            .0
            .send(Command::Execute("SELECT 1 FROM dual".into()))
            .is_err()
    );
    let roots = reader.load(Scope::Roots);
    assert!(roots.schemas.iter().all(|s| s.objects.is_empty()));
    let group = |kind| Scope::Group("DBEAR".into(), kind);
    for kind in [Kind::Table, Kind::Index, Kind::Procedure, Kind::Trigger] {
        let catalog = reader.load(group(kind));
        let rows = objects(&catalog, "DBEAR");
        assert!(rows.len() >= 2000, "{kind:?}: {}", rows.len());
        assert!(
            rows.iter()
                .all(|o| o.kind == kind && o.columns.is_empty() && o.sections.is_empty())
        );
    }
    let sample = table("DBEAR", &reader.load(group(Kind::Table)), "DBEAR_SCALE_T1");
    let details = reader.load(sample.clone());
    let [obj] = objects(&details, "DBEAR") else {
        panic!("expected one table")
    };
    assert!(obj.columns.len() == 4 && obj.columns[0].primary_key);
    assert_eq!(obj.columns[2].details.default_sql.as_deref(), Some("12"));
    assert_eq!(obj.sections["Triggers"], ["DBEAR_SCALE_R1"]);
    assert_eq!(obj.sections["Índices"].len(), 1);

    // Submit an editor query with an open transaction while reading 8,000
    // identities, then fetch the next page after catalog completion.
    editor.sql("INSERT INTO DBEAR_SCALE_T1 (id) VALUES (42)");
    let names_start = Instant::now();
    reader.0.send(Command::LoadMetadata(Scope::Names)).unwrap();
    reader.wait_for_query("OBJECTS");
    assert!(reader.0.send(Command::LoadMetadata(Scope::Names)).is_err());
    let start = Instant::now();
    let page = editor.sql("SELECT level n FROM dual CONNECT BY level <= 205");
    println!("SQL during Names {:?}", start.elapsed());
    let Event::Catalog(names) = reader.next() else {
        panic!("missing Names")
    };
    println!("Names {:?}", names_start.elapsed());
    assert!(objects(&names, "DBEAR").len() >= 8000);
    editor
        .0
        .send(Command::FetchRows(page.cursor.unwrap()))
        .unwrap();
    let Event::Finished(next) = editor.next() else {
        panic!("lost editor cursor")
    };
    assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("101"));
    editor.0.send(Command::CheckTransaction).unwrap();
    assert!(matches!(editor.next(), Event::TransactionOpen(true)));
    editor.sql("ROLLBACK");
    let count = editor.sql("SELECT COUNT(*) FROM DBEAR_SCALE_T1");
    assert_eq!(count.sets[0].rows[0][0].as_deref(), Some("0"));

    let search = reader.load(Scope::Search("updated_at".into(), vec!["DBEAR".into()]));
    let hits = &search.search_parents.as_ref().unwrap()["DBEAR"];
    assert_eq!(
        hits.iter()
            .filter(|s| s.starts_with("DBEAR_SCALE_T"))
            .count(),
        2000
    );
    editor.sql("ALTER TABLE DBEAR_SCALE_T2 ADD CONSTRAINT DBEAR_SCALE_LINK FOREIGN KEY (id) REFERENCES DBEAR_SCALE_T1(id)");
    let links = reader.load(Scope::Search(
        "dbear_scale_link".into(),
        vec!["DBEAR".into()],
    ));
    let hits = &links.search_parents.as_ref().unwrap()["DBEAR"];
    assert!(hits.contains("DBEAR_SCALE_T1") && hits.contains("DBEAR_SCALE_T2"));
    editor.sql("ALTER TABLE DBEAR_SCALE_T2 DROP CONSTRAINT DBEAR_SCALE_LINK");
    reader.0.send(Command::LoadMetadata(Scope::Full)).unwrap();
    reader.wait_for_query("TAB_COLS");
    let start = Instant::now();
    reader.0.cancel();
    assert!(matches!(
        reader.next(),
        Event::Error(_) | Event::Disconnected(_)
    ));
    println!("Cancel while reading columns {:?}", start.elapsed());
    drop(reader);
    let reader = Db::open(SessionPurpose::Catalog(None));
    editor.sql("ALTER TABLE DBEAR_SCALE_T1 ADD new_col NUMBER");
    assert!(editor.0.take_catalog_change().ddl);
    let changed = reader.load(sample);
    assert_eq!(objects(&changed, "DBEAR")[0].columns[4].name, "NEW_COL");
    editor.sql("ALTER TABLE DBEAR_SCALE_T1 DROP COLUMN new_col");
    let full = reader.load(Scope::Full);
    let columns = objects(&full, "DBEAR")
        .iter()
        .filter(|o| o.name.starts_with("DBEAR_SCALE_T"))
        .map(|o| o.columns.len())
        .sum::<usize>();
    assert_eq!(columns, 8000);

    // CURRENT_SCHEMA differs from SESSION_USER. USER_* cannot supply
    // the granted table, its composite key or its comments.
    editor.sql("ALTER SESSION SET CURRENT_SCHEMA = DBEAR_PUMP");
    let context = editor.0.take_catalog_change().context.unwrap().unwrap();
    let other = Db::scoped(SessionPurpose::Catalog(Some(context)), "DBEAR_PUMP");
    let owner = "DBEAR_PUMP";
    assert_eq!(other.load(Scope::Roots).default_schema, owner);
    let group = other.load(Scope::Group(owner.into(), Kind::Table));
    let pair = other.load(table(owner, &group, "DBEAR_SCALE_PAIR"));
    let columns = &objects(&pair, owner)[0].columns;
    assert!(columns[0].primary_key && columns[1].primary_key && !columns[2].primary_key);
    assert_eq!(columns[2].details.comment, "shared");
}
