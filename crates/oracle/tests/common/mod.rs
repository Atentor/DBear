use database::{Catalog, CatalogScope, Command, DbObject, Event, ObjectKind};

/// Exercise the very same catalog fragments on OCI/11g and the native driver.
pub fn verify_fragments(mut run: impl FnMut(Command) -> Event, owner: &str, expected: &DbObject) {
    let mut cache = Catalog::default();
    let mut load = |cache: &mut Catalog, scope: CatalogScope| {
        let event = run(Command::LoadMetadata(scope.clone()));
        let Event::Catalog(fragment) = event else {
            panic!("{scope:?} -> {event:?}")
        };
        cache.merge(scope, fragment);
    };
    load(&mut cache, CatalogScope::Roots);
    assert!(cache.schemas.iter().all(|s| s.objects.is_empty()));
    let group = CatalogScope::Group(owner.to_owned(), ObjectKind::Table);
    load(&mut cache, group);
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
