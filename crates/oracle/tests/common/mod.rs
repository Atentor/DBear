use database::{
    Catalog, CatalogScope, Command, DbObject, Event, GridBatch, GridChange, ObjectKind, QueryResult,
};

/// Observe committed rows from an independent connection, on both drivers.
pub fn verify_autocommit(
    session: &dbear_oracle::Session,
    next: impl Fn() -> Event,
    other: impl Fn(&str) -> QueryResult,
) {
    let run = |command, auto| {
        session.send_with_autocommit(command, auto).unwrap();
        next()
    };
    let sql = |text: &str, auto| match run(Command::GridQuery(text.into()), auto) {
        Event::Finished(result) => result,
        event => panic!("{text}: {event:?}"),
    };
    let table = format!("DBEAR_AUTO_{}", std::process::id());
    let select = format!("SELECT id FROM {table} ORDER BY id");
    let count = || other(&select).sets[0].rows.len();
    let insert = |id| format!("INSERT INTO {table} VALUES ({id})");
    sql(
        &format!("CREATE TABLE {table} (id NUMBER PRIMARY KEY)"),
        true,
    );
    let bound = |sql: String, binds| {
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
        delivery.binds = binds;
        match run(
            Command::Interactive {
                sql,
                script: false,
                delivery,
            },
            false,
        ) {
            Event::Finished(result) => result,
            event => panic!("bound statement failed: {event:?}"),
        }
    };
    let insert_bound = bound(
        format!(
            "INSERT INTO {table} VALUES (TO_NUMBER(REPLACE(:1,'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1))))"
        ),
        vec![Some("77.01".into())],
    );
    assert_eq!(insert_bound.affected, 1);
    let read_bound = bound(
        format!(
            "SELECT :1, :2, TO_CHAR(TO_DATE(:3,'FXYYYY-MM-DD'),'YYYY-MM-DD'), :4 FROM {table} WHERE id = TO_NUMBER(REPLACE(:5,'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1)))"
        ),
        vec![
            Some("D'Avila; --".into()),
            Some("001".into()),
            Some("2024-02-29".into()),
            None,
            Some("77.01".into()),
        ],
    );
    assert_eq!(
        read_bound.sets[0].rows[0],
        [
            Some("D'Avila; --".into()),
            Some("001".into()),
            Some("2024-02-29".into()),
            None
        ]
    );
    assert_eq!(count(), 0);
    sql("ROLLBACK", false);
    assert!(!sql(&insert(1), true).notices.contains("Use COMMIT"));
    sql(&format!("BEGIN {}; END;", insert(2)), true);
    assert_eq!(count(), 2);

    assert!(sql(&insert(3), false).notices.contains("Use COMMIT"));
    let page = sql("SELECT level FROM dual CONNECT BY level <= 101", false);
    assert!(matches!(run(Command::Ping, true), Event::Pong));
    let Event::Finished(last) = run(Command::FetchRows(page.cursor.unwrap()), false) else {
        panic!("ping closed the cursor")
    };
    assert_eq!(last.sets[0].rows[0][0].as_deref(), Some("101"));
    assert_eq!(sql(&select, false).sets[0].rows.len(), 3);
    sql(&insert(4), true);
    assert_eq!(count(), 2);
    sql("ROLLBACK", false);
    sql(&format!("SAVEPOINT s; {}", insert(3)), true);
    assert_eq!(count(), 2);
    sql("ROLLBACK", true);

    let failed = format!("{}; {}", insert(3), insert(1));
    assert!(matches!(
        run(Command::GridQuery(failed), true),
        Event::Error(_)
    ));
    assert_eq!(count(), 2);
    sql("ROLLBACK", true);

    let target = sql(&select, false).grid.unwrap().unwrap();
    let save = |id: i32, auto| {
        run(
            Command::SaveGrid(GridBatch {
                target: target.clone(),
                changes: vec![GridChange::Insert {
                    values: vec![(0, Some(id.to_string()))],
                }],
            }),
            auto,
        )
    };
    assert!(matches!(save(1, false), Event::Error(_)));
    assert!(matches!(
        run(Command::CheckTransaction, false),
        Event::TransactionOpen(false)
    ));
    assert!(matches!(save(3, false), Event::GridSaved(s) if s.in_transaction));
    assert!(matches!(save(1, false), Event::Error(_)));
    assert_eq!(sql(&select, false).sets[0].rows.len(), 3);
    assert_eq!(count(), 2);
    sql("ROLLBACK", false);
    assert!(matches!(save(3, true), Event::GridSaved(s) if !s.in_transaction));
    assert_eq!(count(), 3);
    sql(&insert(4), false);
    sql("COMMIT", false);
    assert_eq!(count(), 4);
    sql(&format!("DROP TABLE {table} PURGE"), true);
}

/// Exercise the very same catalog fragments on OCI/11g and the native driver.
pub fn verify_fragments(mut run: impl FnMut(Command) -> Event, owner: &str, expected: &DbObject) {
    let mut cache = Catalog::default();
    let mut load = |cache: &mut Catalog, scope: CatalogScope| {
        let event = run(Command::LoadMetadata(scope.clone()));
        let Event::Catalog(fragment) = event else {
            panic!("{scope:?} -> {event:?}")
        };
        let objects = fragment
            .schemas
            .iter()
            .map(|s| s.objects.len())
            .sum::<usize>();
        cache.merge(scope, fragment);
        objects
    };
    load(&mut cache, CatalogScope::Roots);
    assert!(cache.schemas.iter().all(|s| s.objects.is_empty()));
    let lookup = CatalogScope::Lookup {
        schema: None,
        name: expected.name.clone(),
    };
    assert_eq!(load(&mut cache, lookup.clone()), 1);
    let named = &cache.schemas[0].objects;
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].oid, expected.oid);
    assert!(named[0].columns.is_empty());
    assert!(cache.loaded(&lookup));
    let wrong_case = expected.name.to_ascii_lowercase();
    assert_ne!(wrong_case, expected.name);
    let miss = CatalogScope::Lookup {
        schema: Some(owner.to_owned()),
        name: wrong_case,
    };
    assert_eq!(load(&mut cache, miss.clone()), 0);
    assert!(cache.loaded(&miss));
    assert_eq!(cache.schemas[0].objects.len(), 1);

    let group = CatalogScope::Group(owner.to_owned(), ObjectKind::Table);
    load(&mut cache, group);
    assert!(!cache.loaded(&miss));
    let table = |catalog: &Catalog| {
        catalog
            .schemas
            .iter()
            .find(|s| s.name == owner)
            .unwrap()
            .objects
            .iter()
            .find(|o| o.oid == expected.oid)
            .unwrap()
            .clone()
    };
    assert!(table(&cache).columns.is_empty());
    load(
        &mut cache,
        CatalogScope::Object(
            owner.to_owned(),
            ObjectKind::Table,
            expected.oid,
            expected.name.clone(),
        ),
    );
    let details = table(&cache);
    assert_eq!(details.columns.len(), expected.columns.len());
    assert_eq!(details.columns[0].name, expected.columns[0].name);
    assert_eq!(
        details.columns[2].details.default_sql,
        expected.columns[2].details.default_sql
    );
    assert_eq!(details.sections, expected.sections);
    assert_eq!(details.table_options, expected.table_options);
    load(&mut cache, CatalogScope::Names);
    assert_eq!(table(&cache).columns.len(), expected.columns.len());
    load(&mut cache, CatalogScope::Sections);
    assert!(cache.sections.contains_key("Servidor"));
}
