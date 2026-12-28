//! CPU cost of an egui pass including scrolling, excluding tessellation/GPU.
//! cargo test -p explorer --release --test navigation -- --ignored --nocapture
use database::{Catalog, CatalogScope, Column, DbObject, Engine, ObjectKind, Schema};
use egui::{Context, Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, ScrollArea, vec2};
use explorer::{Action, Group, Target, Tree};
use std::time::Instant;

fn catalog(count: u32) -> Catalog {
    let objects = (1..=count)
        .map(|oid| DbObject {
            oid,
            name: format!("pedidos_{oid:05}"),
            kind: ObjectKind::Table,
            columns: vec![Column {
                name: "código".into(),
                data_type: "int".into(),
                nullable: false,
                primary_key: true,
                details: Default::default(),
            }],
            routine_name: None,
            return_type: None,
            routine_args: None,
            is_domain: false,
            ordered_set: false,
            table_options: None,
            size: None,
            sections: Default::default(),
        })
        .collect();
    Catalog {
        schemas: vec![Schema {
            name: "public".into(),
            objects,
        }],
        ..Default::default()
    }
}

#[test]
#[ignore = "release benchmark using a synthetic catalog"]
fn scroll_and_search() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut tree = Tree::default();
    let catalog = catalog(50_000);
    let mut time = 0.;
    for filter in ["", "pedidos", "PEDIDOS_50000", "CÓD"] {
        let mut samples = Vec::with_capacity(40);
        for i in 0..43 {
            time += 0.25; // Allow a pending search to settle before measuring.
            let input = RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(340., 600.))),
                ..Default::default()
            };
            let now = Instant::now();
            let output = ctx.run_ui(input, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .vertical_scroll_offset(if filter == "PEDIDOS_50000" {
                        0.
                    } else {
                        i as f32 * 120.
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.push_id(1, |ui| {
                            tree.show(ui, "db", &catalog, filter);
                        });
                    });
            });
            let ms = now.elapsed().as_secs_f64() * 1000.;
            if i < 3 {
                println!("filter={filter:?} warmup={i} {ms:.3} ms");
            } else {
                assert!(output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(t)
                        if t.galley.text().starts_with("pedidos_")
                        && (filter != "PEDIDOS_50000" || t.galley.text() == "pedidos_50000"))
                }));
                samples.push(ms);
            }
            output.drop_without_applying_deltas();
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "50k tables, filter={filter:?}, n=40 p50={:.3} ms p95={:.3} ms",
            samples[19], samples[37]
        );
    }
}

struct Frame {
    text: Vec<(String, Pos2)>,
    height: f32,
    action: Option<Action>,
}

impl Frame {
    fn has(&self, name: &str) -> bool {
        self.text.iter().any(|(label, _)| label == name)
    }

    fn click(&self, label: &str, button: PointerButton) -> Vec<Event> {
        let pos = self.text.iter().find(|(name, _)| name == label).unwrap().1;
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }
}

fn frame(
    ctx: &Context,
    tree: &mut Tree,
    catalog: &Catalog,
    time: f64,
    offset: f32,
    filter: &str,
    events: Vec<Event>,
) -> Frame {
    let mut action = None;
    let mut height = 0.;
    let output = ctx.run_ui(
        RawInput {
            time: Some(time),
            events,
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(340., 600.))),
            ..Default::default()
        },
        |ui| {
            let contents = ScrollArea::vertical()
                .auto_shrink([false, false])
                .vertical_scroll_offset(offset)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    ui.push_id(1, |ui| {
                        if let Some(a) = tree.show(ui, "db", catalog, filter) {
                            action = Some(a);
                        }
                    });
                });
            height = contents.content_size.y;
        },
    );
    let text = output
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Text(t) = &shape.shape else {
                return None;
            };
            Some((
                t.galley.text().to_string(),
                Rect::from_min_size(t.pos, t.galley.size()).center(),
            ))
        })
        .collect();
    output.drop_without_applying_deltas();
    Frame {
        text,
        height,
        action,
    }
}

#[test]
fn virtual_scroll_keeps_height_identity_and_keyboard_focus() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(20_000);
    let mut tree = Tree::default();
    let first = frame(&ctx, &mut tree, &catalog, 0., 0., "", vec![]);
    assert!(first.has("pedidos_00001"));
    let middle = frame(&ctx, &mut tree, &catalog, 1., 200_000., "", vec![]);
    assert_eq!(middle.height, first.height);
    assert!(middle.has("pedidos_10000"));
    assert!(!middle.has("pedidos_00001"));
    assert!(
        middle
            .text
            .iter()
            .filter(|(s, _)| s.starts_with("pedidos_"))
            .count()
            <= 31
    );
    let clicked = frame(
        &ctx,
        &mut tree,
        &catalog,
        2.,
        200_000.,
        "",
        middle.click("pedidos_10000", PointerButton::Primary),
    );
    assert!(matches!(clicked.action, Some(Action::Select)));
    let expanded = frame(&ctx, &mut tree, &catalog, 3., 200_020., "", vec![]);
    assert!(expanded.height > first.height && expanded.has("código"));
    let open = frame(
        &ctx,
        &mut tree,
        &catalog,
        4.,
        200_020.,
        "",
        vec![Event::Key {
            key: egui::Key::F4,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(
        matches!(open.action, Some(Action::Inspect { spec, page: Some("Propriedades") }) if spec.title == "pedidos_10000")
    );
    catalog.schemas[0].objects.drain(..9_999);
    tree.invalidate_catalog();
    let refreshed = frame(&ctx, &mut tree, &catalog, 5., 0., "", vec![]);
    assert!(refreshed.has("pedidos_10000") && refreshed.has("código"));
}

#[test]
fn debounce_defers_full_search_and_clearing_restores_collapsed_groups() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(2);
    catalog.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    let mut tree = Tree::default();
    let collapsed = Id::unique(("schema", "public"))
        .with(ObjectKind::Table)
        .value();
    tree.restore_expansion([collapsed].into());
    for (t, filter) in [(0., "C"), (0.1, "CÓD"), (0.22, "CÓD")] {
        let pending = frame(&ctx, &mut tree, &catalog, t, 0., filter, vec![]);
        assert!(!pending.has("pedidos_00001"));
        assert_eq!(tree.request(), None);
    }
    frame(&ctx, &mut tree, &catalog, 0.30, 0., "CÓD", vec![]);
    assert_eq!(tree.request(), Some(&CatalogScope::Full));
    catalog.partial = None;
    tree.invalidate_catalog();
    let matches = frame(&ctx, &mut tree, &catalog, 0.4, 0., "CÓD", vec![]);
    assert!(matches.has("código") && matches.has("pedidos_00002"));
    let restored = frame(&ctx, &mut tree, &catalog, 0.41, 0., "", vec![]);
    assert!(!restored.has("pedidos_00002"));
    assert_eq!(tree.expansion(), &[collapsed].into());
}

#[test]
fn requests_only_open_groups_and_visible_object_details() {
    for (engine, legacy) in [
        (Engine::PostgreSql, false),
        (Engine::Oracle, false),
        (Engine::Oracle, true),
    ] {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut catalog = catalog(0);
        catalog.engine = engine;
        catalog.oracle_legacy = legacy;
        catalog.partial = Some([CatalogScope::Roots].into());
        let mut tree = Tree::default();
        let group = CatalogScope::Group("public".into(), ObjectKind::Table);
        let pending = frame(&ctx, &mut tree, &catalog, 1., 0., "", vec![]);
        assert!(pending.has("Metadados pendentes"));
        assert_eq!(tree.request(), Some(&group));
        catalog.partial.as_mut().unwrap().insert(group);
        catalog.schemas = self::catalog(2).schemas;
        tree.invalidate_catalog();
        let names = frame(&ctx, &mut tree, &catalog, 2., 0., "", vec![]);
        assert_eq!(tree.request(), None);
        frame(
            &ctx,
            &mut tree,
            &catalog,
            3.,
            0.,
            "",
            names.click("pedidos_00002", PointerButton::Primary),
        );
        frame(&ctx, &mut tree, &catalog, 4., 0., "", vec![]);
        let details = CatalogScope::Object(
            "public".into(),
            ObjectKind::Table,
            2,
            "pedidos_00002".into(),
        );
        assert_eq!(tree.request(), Some(&details));
        catalog.partial.as_mut().unwrap().insert(details);
        tree.invalidate_catalog();
        let loaded = frame(&ctx, &mut tree, &catalog, 5., 0., "", vec![]);
        assert!(loaded.has("código"));
        assert_eq!(tree.request(), None);
    }
}

#[test]
fn oracle_legacy_defers_menu_until_columns_arrive() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(1);
    catalog.engine = Engine::Oracle;
    catalog.oracle_legacy = true;
    catalog.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    let columns = std::mem::take(&mut catalog.schemas[0].objects[0].columns);
    let mut tree = Tree::default();
    let names = frame(&ctx, &mut tree, &catalog, 0., 0., "", vec![]);
    frame(
        &ctx,
        &mut tree,
        &catalog,
        1.,
        0.,
        "",
        names.click("pedidos_00001", PointerButton::Secondary),
    );
    let pending = frame(&ctx, &mut tree, &catalog, 1.1, 0., "", vec![]);
    assert!(pending.has("Detalhes pendentes"));
    assert!(!pending.has("Visualizar 200 linhas"));
    let details = CatalogScope::Object(
        "public".into(),
        ObjectKind::Table,
        1,
        "pedidos_00001".into(),
    );
    assert_eq!(tree.request(), Some(&details));
    assert!(tree.expansion().is_empty());
    catalog.schemas[0].objects[0].columns = columns;
    catalog.partial.as_mut().unwrap().insert(details);
    tree.invalidate_catalog();
    frame(&ctx, &mut tree, &catalog, 1.2, 0., "", vec![]);
    let loaded = frame(&ctx, &mut tree, &catalog, 1.3, 0., "", vec![]);
    assert!(loaded.has("Visualizar 200 linhas"));
    assert_eq!(tree.request(), None);
}

#[test]
fn oracle_restores_package_and_global_sections_in_order() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(1);
    catalog.engine = Engine::Oracle;
    catalog.oracle_legacy = true;
    catalog.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    catalog.schemas[0].objects[0].kind = ObjectKind::Package;
    let packages = Id::unique(("schema", "public")).with(ObjectKind::Package);
    let package = packages.with(1_u32);
    let mut tree = Tree::default();
    tree.restore_expansion(
        [
            packages.value(),
            package.value(),
            package.with("procedures").value(),
            Id::unique("server").with("info").value(),
        ]
        .into(),
    );
    frame(&ctx, &mut tree, &catalog, 1., 0., "", vec![]);
    let details = CatalogScope::Object(
        "public".into(),
        ObjectKind::Package,
        1,
        "pedidos_00001".into(),
    );
    assert_eq!(tree.request(), Some(&details));
    catalog.schemas[0].objects[0]
        .sections
        .insert("Procedimentos".into(), vec!["EMITIR_PEDIDO".into()]);
    catalog.partial.as_mut().unwrap().insert(details);
    tree.invalidate_catalog();
    let expanded = frame(&ctx, &mut tree, &catalog, 2., 0., "", vec![]);
    assert!(expanded.has("EMITIR_PEDIDO"));
    assert_eq!(tree.request(), Some(&CatalogScope::Sections));
    let mut sections = Catalog::default();
    sections
        .sections
        .insert("Servidor".into(), vec!["Oracle · 11g".into()]);
    catalog.merge(CatalogScope::Sections, sections);
    tree.invalidate_catalog();
    let loaded = frame(&ctx, &mut tree, &catalog, 3., 0., "", vec![]);
    assert!(loaded.has("Oracle · 11g") && loaded.has("EMITIR_PEDIDO"));
    assert_eq!(tree.request(), None);
}

#[test]
fn restored_index_uses_parent_oid_then_group_and_never_a_replacement_table() {
    let mut catalog = catalog(1);
    catalog.schemas[0].objects[0]
        .sections
        .insert("Índices".into(), vec!["pk".into()]);
    let table = &catalog.schemas[0].objects[0];
    let target = Target::Item(Group::table("Índices", "public", table), "pk");
    let Some(Action::Inspect { mut spec, .. }) = target.open(&catalog) else {
        panic!()
    };
    let mut missing = catalog.clone();
    missing.schemas[0].objects[0].oid += 1;
    assert_eq!(spec.scope(&missing), CatalogScope::Names);
    assert!(!spec.refresh(&missing));
    catalog.partial = Some([CatalogScope::Roots].into());
    let details = CatalogScope::Object(
        "public".into(),
        ObjectKind::Table,
        1,
        "pedidos_00001".into(),
    );
    assert_eq!(spec.scope(&catalog), details);
    catalog.partial.as_mut().unwrap().insert(details);
    assert_eq!(
        spec.scope(&catalog),
        CatalogScope::Group("public".into(), ObjectKind::Index)
    );
    let mut index = catalog.schemas[0].objects[0].clone();
    index.kind = ObjectKind::Index;
    index.name = "pk".into();
    index.oid = 2;
    catalog.schemas[0].objects.push(index);
    let mut detached = catalog.clone();
    detached.schemas[0].objects[0].sections.clear();
    spec.resolve_index(&detached);
    assert!(spec.target(&detached).is_none());
    spec.resolve_index(&catalog);
    assert!(
        matches!(spec.target(&catalog), Some(Target::Object(_, obj)) if obj.kind == ObjectKind::Index && obj.oid == 2)
    );
}

#[test]
fn restored_expansions_only_fetch_the_current_viewport_and_refresh_discards_details() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut snapshot = catalog(2_000);
    let mut tree = Tree::default();
    let tables = Id::unique(("schema", "public")).with(ObjectKind::Table);
    tree.restore_expansion(
        (1..=2_000_u32)
            .map(|oid| tables.with(oid).value())
            .collect(),
    );
    snapshot.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    frame(&ctx, &mut tree, &snapshot, 1., 0., "", vec![]);
    assert!(matches!(
        tree.request(),
        Some(CatalogScope::Object(_, _, 1, _))
    ));
    frame(&ctx, &mut tree, &snapshot, 2., 40_000., "", vec![]);
    let fetched = tree.request().cloned().unwrap();
    assert!(matches!(fetched, CatalogScope::Object(_, _, 995..=1005, _)));
    snapshot.partial.as_mut().unwrap().insert(fetched.clone());
    snapshot.merge(
        CatalogScope::Group("public".into(), ObjectKind::Table),
        catalog(2_000),
    );
    assert!(!snapshot.loaded(&fetched));
}

#[test]
fn oracle_object_grid_cannot_assume_a_package_body_is_absent() {
    let mut snapshot = catalog(1);
    snapshot.engine = Engine::Oracle;
    snapshot.schemas[0].objects[0].kind = ObjectKind::Package;
    snapshot.partial = Some(
        [
            CatalogScope::Roots,
            CatalogScope::Group("public".into(), ObjectKind::Package),
        ]
        .into(),
    );
    let Some(Action::Inspect { spec, .. }) = Target::Schema("public").open(&snapshot) else {
        panic!()
    };
    assert!(
        spec.selected_item(&snapshot, "Objetos", "pedidos_00001")
            .is_none()
    );
    snapshot
        .partial
        .as_mut()
        .unwrap()
        .insert(CatalogScope::Names);
    assert!(
        spec.selected_item(&snapshot, "Objetos", "pedidos_00001")
            .is_some()
    );
}

#[test]
fn postgres_sizes_follow_visible_rows_and_cache_missing_answers() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(2_000);
    catalog.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    let mut tree = Tree::default();
    for (time, offset) in [(0., 0.), (0.08, 400.), (0.16, 2000.)] {
        frame(&ctx, &mut tree, &catalog, time, offset, "", vec![]);
        assert_eq!(tree.request(), None);
    }
    let settled = frame(&ctx, &mut tree, &catalog, 0.32, 2000., "", vec![]);
    let Some(CatalogScope::Sizes(ids)) = tree.request().cloned() else {
        panic!()
    };
    assert!(!ids.is_empty() && ids.len() <= 31);
    assert!(
        ids.iter()
            .all(|oid| settled.has(&format!("pedidos_{oid:05}")))
    );
    assert!(!ids.contains(&1));
    let mut update = Catalog::default();
    update.put_relation_size(ids[0], "8 KB".into());
    update.put_relation_size(1, "1 MB".into());
    catalog.merge(CatalogScope::Sizes(ids.clone()), update);
    assert!(catalog.loaded(&CatalogScope::Sizes(ids)));
    assert!(catalog.schemas[0].objects[0].size.is_none());
    // Size labels do not alter the projection, even for empty replies.
    let rendered = frame(&ctx, &mut tree, &catalog, 0.5, 2000., "", vec![]);
    assert!(rendered.has("8 KB"));
    frame(&ctx, &mut tree, &catalog, 0.7, 2000., "", vec![]);
    assert_eq!(tree.request(), None);
    frame(&ctx, &mut tree, &catalog, 1., 0., "", vec![]);
    frame(&ctx, &mut tree, &catalog, 1.2, 0., "", vec![]);
    let empty = tree.request().unwrap().clone();
    catalog.merge(empty.clone(), Catalog::default());
    assert!(catalog.loaded(&empty));
    frame(&ctx, &mut tree, &catalog, 1.4, 0., "", vec![]);
    assert_eq!(tree.request(), None);
    catalog.engine = Engine::Oracle;
    tree.invalidate_catalog();
    frame(&ctx, &mut tree, &catalog, 2., 4400., "", vec![]);
    frame(&ctx, &mut tree, &catalog, 2.2, 4400., "", vec![]);
    assert_eq!(tree.request(), None);
}

#[test]
fn merging_names_preserves_only_matching_details_and_reindexes_sizes() {
    let mut snapshot = catalog(3);
    let details = |oid| {
        CatalogScope::Object(
            "public".into(),
            ObjectKind::Table,
            oid,
            format!("pedidos_{oid:05}"),
        )
    };
    snapshot.partial = Some([CatalogScope::Roots, details(1), details(3)].into());
    let mut labels = Catalog::default();
    labels.put_relation_size(2, "2 KB".into());
    snapshot.merge(CatalogScope::Sizes(vec![2]), labels);
    let mut names = catalog(3);
    let objects = &mut names.schemas[0].objects;
    for object in objects.iter_mut() {
        object.columns.clear();
    }
    objects[2].oid = 4; // Same name, replacement relation.
    objects.reverse();
    let mut routine = objects[0].clone();
    routine.kind = ObjectKind::Function;
    objects.push(routine); // OIDs may coincide across pg_class and pg_proc.
    snapshot.merge(CatalogScope::Names, names);
    let objects = &snapshot.schemas[0].objects;
    assert!(objects[0].columns.is_empty());
    assert_eq!(objects[1].size.as_deref(), Some("2 KB"));
    assert_eq!(objects[2].columns[0].name, "código");
    let mut labels = Catalog::default();
    labels.put_relation_size(4, "4 KB".into());
    snapshot.merge(CatalogScope::Sizes(vec![4]), labels);
    let objects = &snapshot.schemas[0].objects;
    assert_eq!(objects[0].size.as_deref(), Some("4 KB"));
    assert_eq!(objects[1].size.as_deref(), Some("2 KB"));
    assert!(objects[3].size.is_none());
}
