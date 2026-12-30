use database::{Catalog, CatalogScope, DbObject, ObjectKind, Schema};
use std::time::Instant;

fn catalog(count: u32, size: bool) -> Catalog {
    Catalog {
        partial: Some(Default::default()),
        schemas: vec![Schema {
            name: "public".to_owned(),
            objects: (0..count)
                .map(|oid| DbObject {
                    oid,
                    name: format!("table_{oid}"),
                    kind: ObjectKind::Table,
                    routine_name: None,
                    return_type: None,
                    routine_args: None,
                    is_domain: false,
                    ordered_set: false,
                    columns: Vec::new(),
                    table_options: None,
                    size: size.then(|| "16 kB".to_owned()),
                    sections: Default::default(),
                })
                .collect(),
        }],
        ..Default::default()
    }
}

#[test]
#[ignore = "release CPU benchmark for applying catalog responses"]
fn catalog_merge() {
    for count in [10_000, 50_000] {
        for (sizes, reordered) in [(false, false), (true, false), (true, true)] {
            let mut times = Vec::new();
            for _ in 0..30 {
                let mut current = catalog(count, sizes);
                if sizes {
                    current.merge(CatalogScope::Sizes(vec![1]), Catalog::default());
                } else {
                    current
                        .partial
                        .as_mut()
                        .unwrap()
                        .insert(CatalogScope::Object(
                            "public".to_owned(),
                            ObjectKind::Table,
                            1,
                            "table_1".to_owned(),
                        ));
                }
                let mut update = catalog(count, false);
                if reordered {
                    update.schemas[0].objects.reverse();
                }
                let now = Instant::now();
                current.merge(CatalogScope::Names, update);
                times.push(now.elapsed());
                assert_eq!(current.schemas[0].objects.len(), count as usize);
            }
            times.sort_unstable();
            println!(
                "{count} objects, sizes {sizes}, reordered {reordered}, p50 {:?}, p95 {:?}",
                times[14], times[28]
            );
        }
    }
}

#[test]
fn names_refresh_keeps_details_and_size_only_for_the_same_identity() {
    let mut current = catalog(4, true);
    let detailed = CatalogScope::Object("public".into(), ObjectKind::Table, 1, "table_1".into());
    current.partial.as_mut().unwrap().insert(detailed);
    current.schemas[0].objects[1]
        .sections
        .insert("definition".into(), vec!["SELECT 1".into()]);
    current.merge(CatalogScope::Sizes(vec![0, 1, 2, 3]), Catalog::default());

    current.merge(CatalogScope::Names, catalog(4, false));
    let objects = &current.schemas[0].objects;
    assert!(
        objects
            .iter()
            .all(|object| object.size.as_deref() == Some("16 kB"))
    );
    assert!(objects[1].sections.contains_key("definition"));

    let mut reordered = catalog(4, false);
    let objects = &mut reordered.schemas[0].objects;
    objects[0].name = "renamed".into();
    objects[2].kind = ObjectKind::Index;
    objects[3].oid = 20;
    objects.reverse();
    current.merge(CatalogScope::Names, reordered);

    let objects = &current.schemas[0].objects;
    assert_eq!(
        objects.iter().map(|object| object.oid).collect::<Vec<_>>(),
        [20, 2, 1, 0]
    );
    assert!(objects[0].size.is_none());
    assert!(objects[1].size.is_none());
    assert_eq!(objects[2].size.as_deref(), Some("16 kB"));
    assert!(objects[2].sections.contains_key("definition"));
    assert!(objects[3].size.is_none());

    let mut sizes = Catalog::default();
    sizes.put_relation_size(1, "32 kB".into());
    current.merge(CatalogScope::Sizes(vec![1]), sizes);
    assert_eq!(current.schemas[0].objects[2].size.as_deref(), Some("32 kB"));
    assert!(current.schemas[0].objects[1].size.is_none());
}

#[test]
fn exact_lookup_upserts_only_its_objects_and_refresh_clears_misses() {
    let lookup = |name: &str| CatalogScope::Lookup {
        schema: None,
        name: name.into(),
    };
    let mut current = catalog(2, true);
    current.schemas[0].objects[0]
        .sections
        .insert("detail".into(), vec!["existing".into()]);
    let mut fragment = catalog(1, false);
    let mut new = fragment.schemas[0].objects[0].clone();
    new.kind = ObjectKind::Function;
    new.oid = 42;
    fragment.schemas[0].objects.push(new);
    current.merge(lookup("table_0"), fragment);
    assert!(current.loaded(&lookup("table_0")));
    assert_eq!(current.schemas[0].objects.len(), 3);
    assert_eq!(
        current.schemas[0].objects[0].sections["detail"],
        ["existing"]
    );
    assert_eq!(current.schemas[0].objects[0].size.as_deref(), Some("16 kB"));
    assert_eq!(current.schemas[0].objects[1].oid, 1);
    assert_eq!(current.schemas[0].objects[2].oid, 42);
    assert!(!current.loaded(&CatalogScope::Names));

    current.merge(lookup("absent"), Catalog::default());
    assert!(current.loaded(&lookup("absent")));
    assert_eq!(current.schemas[0].objects.len(), 3);
    current.merge(CatalogScope::Names, catalog(2, false));
    assert!(!current.loaded(&lookup("absent")));
    assert!(!current.loaded(&lookup("table_0")));
}

#[test]
#[ignore = "release CPU benchmark for the first size lookup"]
fn first_size_lookup() {
    let mut times = Vec::new();
    for _ in 0..30 {
        let mut current = catalog(50_000, false);
        let mut sizes = Catalog::default();
        sizes.put_relation_size(42, "16 kB".into());
        let now = Instant::now();
        current.merge(CatalogScope::Sizes(vec![42]), sizes);
        times.push(now.elapsed());
        assert_eq!(
            current.schemas[0].objects[42].size.as_deref(),
            Some("16 kB")
        );
    }
    times.sort_unstable();
    println!(
        "50000 objects, first size lookup, p50 {:?}, p95 {:?}",
        times[14], times[28]
    );
}
