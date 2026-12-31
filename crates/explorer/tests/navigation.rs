//! CPU cost of an egui pass including scrolling, excluding tessellation/GPU.
//! cargo test -p explorer --release --test navigation -- --ignored --nocapture
use database::{Catalog, CatalogScope, Column, DbObject, Engine, ObjectKind, Schema};
use egui::{Context, Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, ScrollArea, vec2};
use explorer::{Action, Group, Target, Tree};
use std::time::Instant;

fn tables_open() -> Tree {
    let root = Id::unique("server");
    let db = root.with(("db", "db"));
    let schema = Id::unique(("schema", "public"));
    let path = [
        root,
        root.with("dbs"),
        db,
        db.with("schemas"),
        schema,
        schema.with(ObjectKind::Table),
    ];
    let mut tree = Tree::default();
    tree.restore_expansion(
        path.windows(2)
            .map(|pair| (pair[1].value(), pair[0].value()))
            .collect(),
    );
    tree
}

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
    let mut tree = tables_open();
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

#[test]
#[ignore = "release benchmark using a synthetic catalog"]
fn hover_and_tessellate() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut tree = tables_open();
    let mut catalog = catalog(50_000);
    for obj in &mut catalog.schemas[0].objects {
        obj.size = Some("16 MB".into());
    }
    let mut samples = Vec::new();
    let mut primitives = 0;
    for i in 0..520 {
        let input = RawInput {
            time: Some(i as f64 / 120.),
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(340., 800.))),
            events: vec![Event::PointerMoved(egui::pos2(
                150.,
                20. + (i * 9 % 750) as f32,
            ))],
            ..Default::default()
        };
        let start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .vertical_scroll_offset(450_000.)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    ui.push_id(1, |ui| {
                        assert!(tree.show(ui, "db", &catalog, "").is_none());
                    });
                });
        });
        let meshes = ctx.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
        let ms = start.elapsed().as_secs_f64() * 1000.;
        if i >= 20 {
            samples.push(ms);
            primitives += meshes.len();
        }
        output.drop_without_applying_deltas();
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "50k tables, mouse movement + tessellation, n=500 p50={:.3} ms p95={:.3} ms primitives/frame={:.1}",
        samples[249],
        samples[474],
        primitives as f64 / samples.len() as f64
    );
}

#[test]
fn hover_highlights_rows_immediately_and_shows_clipped_names_after_one_second() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(100);
    for object in &mut catalog.schemas[0].objects {
        object.size = Some("16 MB".into());
    }
    let long = "pedidos_com_um_nome_extremamente_longo_que_nao_cabe";
    catalog.schemas[0].objects[0].name = long.into();
    let mut tree = tables_open();
    let mut render = |time, events| {
        let mut output = ctx.run_ui(
            RawInput {
                time: Some(time),
                events,
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(340., 600.))),
                ..Default::default()
            },
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                assert!(tree.show(ui, "db", &catalog, "").is_none());
            },
        );
        output.textures_delta.clear();
        output
    };
    let mut initial = render(0., vec![]);
    let find = |name: &str| {
        initial
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(t) = &shape.shape
                    && t.galley.text() == name
                {
                    return Some((shape.clip_rect, t.pos));
                }
                None
            })
            .unwrap()
    };
    let (clip, pos) = find(long);
    let (suffix_clip, suffix) = find("16 MB");
    let (next_clip, next_pos) = find("pedidos_00002");
    assert!(clip.right() < suffix.x);
    assert_eq!(next_clip, suffix_clip);
    // Only the long name needs its own clip, even with 20+ sizes on screen.
    let meshes = ctx.tessellate(
        std::mem::take(&mut initial.shapes),
        initial.pixels_per_point,
    );
    assert!(meshes.len() <= 4);

    let pointer = pos + vec2(20., 6.);
    let next_pointer = next_pos + vec2(20., 6.);
    let hover = theme::Palette::new(ctx.global_style().visuals.dark_mode).hover;
    let row_highlighted = |output: &egui::FullOutput, pos| {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Rect(r) if r.fill == hover && r.rect.contains(pos))
        })
    };
    let has_text = |output: &egui::FullOutput, expected| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == expected),
        )
    };
    let clipped_name = format!("{long}  16 MB");
    let object_hint = "Duplo clique para abrir o objeto  ·  F4 para propriedades";
    let hovered = render(0.125, vec![Event::PointerMoved(pointer)]);
    assert!(row_highlighted(&hovered, pointer));
    for frame in [hovered, render(1.124, vec![])] {
        assert!(!has_text(&frame, clipped_name.as_str()));
        assert!(!has_text(&frame, object_hint));
    }
    // The tooltip area may need a layout pass at the same timestamp.
    render(1.125, vec![]);
    let tooltip = render(1.125, vec![]);
    assert!(has_text(&tooltip, clipped_name.as_str()));
    assert!(has_text(&tooltip, object_hint));

    let next = render(1.25, vec![Event::PointerMoved(next_pointer)]);
    assert!(row_highlighted(&next, next_pointer));
    assert!(!row_highlighted(&next, pointer));
    let before_next_tooltip = render(2.249, vec![]);
    assert!(!has_text(&before_next_tooltip, clipped_name.as_str()));
    assert!(!has_text(&before_next_tooltip, object_hint));
    render(2.25, vec![]);
    assert!(has_text(&render(2.25, vec![]), object_hint));
    let left = render(2.375, vec![Event::PointerGone]);
    assert!(!row_highlighted(&left, next_pointer));
    assert_eq!(tree.expansion(), tables_open().expansion());
    assert!(tree.request().is_none());
}

#[test]
fn hovered_row_is_clipped_and_cleared_on_exit_or_refresh() {
    let ctx = Context::default();
    theme::install(&ctx);
    let catalog = catalog(5);
    let mut tree = tables_open();
    let clip = Rect::from_min_size(egui::pos2(16., 8.), vec2(240., 200.));
    let draw = |tree: &mut Tree, event| {
        ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(340., 600.))),
                events: vec![event],
                ..Default::default()
            },
            |ui| {
                ui.set_clip_rect(clip);
                ui.spacing_mut().item_spacing.y = 0.;
                tree.show(ui, "db", &catalog, "");
            },
        )
        .drop_without_applying_deltas();
        tree.hovered_row()
    };
    let first = egui::pos2(90., 15.);
    draw(&mut tree, Event::PointerMoved(first));
    let hovered = draw(&mut tree, Event::PointerMoved(first)).unwrap();
    assert_eq!(hovered, Rect::from_min_size(clip.min, vec2(240., 12.)));
    assert_eq!(draw(&mut tree, Event::PointerGone), None);
    let second = egui::pos2(90., 33.);
    let hovered = draw(&mut tree, Event::PointerMoved(second)).unwrap();
    assert!(hovered.contains(second) && !hovered.contains(first));
    tree.invalidate_catalog();
    assert_eq!(tree.hovered_row(), None);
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

    fn click_arrow(&self, label: &str) -> Vec<Event> {
        let row = self.text.iter().find(|(name, _)| name == label).unwrap().1;
        let right = char::from(theme::Icon::ChevronRight).to_string();
        let down = char::from(theme::Icon::ChevronDown).to_string();
        let (_, pos) = self
            .text
            .iter()
            .find(|(icon, pos)| (icon == &right || icon == &down) && (pos.y - row.y).abs() < 2.)
            .unwrap();
        Self::click_at(*pos, PointerButton::Primary)
    }

    fn click(&self, label: &str, button: PointerButton) -> Vec<Event> {
        let pos = self.text.iter().find(|(name, _)| name == label).unwrap().1;
        Self::click_at(pos, button)
    }

    fn click_at(pos: Pos2, button: PointerButton) -> Vec<Event> {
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
fn focus_is_bound_to_the_visible_row_widget_of_one_connection() {
    let ctx = Context::default();
    theme::install(&ctx);
    let catalog = catalog(1);
    let mut trees = [tables_open(), tables_open()];
    let render = |trees: &mut [Tree; 2], events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(700., 500.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            ui.columns(2, |columns| {
                for (i, ui) in columns.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        trees[i].show(ui, "db", &catalog, "");
                    });
                }
            });
        })
    };
    let frame = render(&mut trees, vec![]);
    let points: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "pedidos_00001" => {
                Some(Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
        .collect();
    frame.drop_without_applying_deltas();
    assert_eq!(points.len(), 2);
    for (i, point) in points.into_iter().enumerate() {
        render(&mut trees, Frame::click_at(point, PointerButton::Primary))
            .drop_without_applying_deltas();
        assert!(trees[i].has_focus(&ctx));
        assert!(!trees[1 - i].has_focus(&ctx));
    }
    trees[1].collapse_all();
    assert!(!trees[1].has_focus(&ctx));
}

#[test]
fn remapped_explorer_keys_follow_the_focused_object_and_leave_ddl_for_review() {
    use egui::Key;
    use shortcuts::{Action as Binding, Bindings};

    let ctx = Context::default();
    theme::install(&ctx);
    let catalog = catalog(3);
    let mut tree = tables_open();
    let mut keys = Bindings::default();
    keys.set(Binding::ExplorerRename, vec!["Ctrl+F2".parse().unwrap()]);
    keys.set(Binding::ExplorerDelete, vec!["Ctrl+F8".parse().unwrap()]);
    keys.set(Binding::ExplorerProperties, vec!["Alt+F3".parse().unwrap()]);
    keys.set(Binding::ExplorerOpenScript, vec!["F6".parse().unwrap()]);
    keys.set(Binding::ExplorerSearch, vec!["F7".parse().unwrap()]);
    shortcuts::install(&ctx, keys);
    let mut now = 0.;
    let mut draw = |events| {
        now += 1.;
        frame(&ctx, &mut tree, &catalog, now, 0., "", events)
    };
    let press = |key, modifiers| {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]
    };
    let screen = draw(vec![]);
    assert!(draw(press(Key::F8, Modifiers::CTRL)).action.is_none());
    draw(screen.click("pedidos_00002", PointerButton::Primary));
    for key in [Key::F2, Key::F4, Key::Delete] {
        assert!(draw(press(key, Modifiers::NONE)).action.is_none());
    }
    assert!(
        matches!(draw(press(Key::F6, Modifiers::NONE)).action, Some(Action::OpenScript(spec)) if spec.title == "pedidos_00002")
    );
    assert!(
        matches!(draw(press(Key::F7, Modifiers::NONE)).action, Some(Action::Filter(name)) if name.is_empty())
    );
    let properties = draw(press(Key::F3, Modifiers::ALT));
    assert!(
        matches!(properties.action, Some(Action::Inspect { spec, page: Some("Propriedades") }) if spec.title == "pedidos_00002")
    );
    let rename = draw(press(Key::F2, Modifiers::CTRL));
    assert!(
        matches!(rename.action, Some(Action::Change(change)) if change.new_name.as_deref() == Some("pedidos_00002"))
    );
    let delete = draw(press(Key::F8, Modifiers::CTRL));
    assert!(
        matches!(delete.action, Some(Action::Change(change)) if change.new_name.is_none() && change.target.contains("pedidos_00002"))
    );
    let focus = ctx.memory(|m| m.focused().unwrap());
    ctx.memory_mut(|m| m.surrender_focus(focus));
    assert!(draw(press(Key::F8, Modifiers::CTRL)).action.is_none());
    draw(screen.click("pedidos_00002", PointerButton::Secondary));
    let menu = draw(vec![]);
    assert!(menu.has("Ctrl+F2") && menu.has("Ctrl+F8") && menu.has("Alt+F3"));
    assert!(!menu.has("F2") && !menu.has("F4"));
    assert!(draw(press(Key::F8, Modifiers::CTRL)).action.is_none());
}

#[test]
fn virtual_scroll_keeps_height_identity_and_keyboard_focus() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(20_000);
    let mut tree = tables_open();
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
        middle.click_arrow("pedidos_10000"),
    );
    assert!(matches!(clicked.action, Some(Action::Select)));
    let expanded = frame(&ctx, &mut tree, &catalog, 3., 200_020., "", vec![]);
    assert!(expanded.height > first.height && expanded.has("Colunas"));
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
    assert!(refreshed.has("pedidos_10000") && refreshed.has("Colunas"));
}

#[test]
fn reopening_a_branch_only_reveals_its_immediate_children() {
    let ctx = Context::default();
    theme::install(&ctx);
    let catalog = catalog(1);
    let mut tree = Tree::default();
    let mut now = 0.;
    let mut draw = |events| {
        now += 1.;
        frame(&ctx, &mut tree, &catalog, now, 0., "", events)
    };
    let mut screen = draw(vec![]);
    assert!(!screen.has("db"));
    for (label, visible, hidden) in [
        ("Bancos de dados", "db", "Esquemas"),
        ("db", "Esquemas", "public"),
        ("Esquemas", "public", "Tabelas"),
        ("public", "Tabelas", "pedidos_00001"),
        ("Tabelas", "pedidos_00001", "Colunas"),
        ("pedidos_00001", "Colunas", "código"),
        ("Colunas", "código", "Nenhum item"),
        ("public", "Esquemas", "Tabelas"),
        ("public", "Tabelas", "pedidos_00001"),
        ("Tabelas", "pedidos_00001", "Colunas"),
        ("pedidos_00001", "Colunas", "código"),
    ] {
        let before = screen.height;
        draw(screen.click(label, PointerButton::Primary));
        screen = draw(vec![]);
        assert_eq!(screen.height, before, "label click toggled {label}");
        draw(screen.click_arrow(label));
        screen = draw(vec![]);
        assert!(screen.has(visible), "{visible} after clicking {label}");
        assert!(!screen.has(hidden), "{hidden} after clicking {label}");
    }
}

#[test]
fn search_results_can_be_collapsed_at_each_level() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(1);
    catalog.schemas[0].objects[0]
        .sections
        .insert("Índices".into(), vec!["pedidos_pk".into()]);
    let mut tree = tables_open();
    let original_expansion = tree.expansion().clone();
    let mut now = 0.;
    let mut draw = |events, filter: &str| {
        now += 1.;
        frame(&ctx, &mut tree, &catalog, now, 0., filter, events)
    };

    draw(vec![], "_pk");
    let mut screen = draw(vec![], "_pk");
    for (branch, child) in [
        ("Índices", "pedidos_pk"),
        ("pedidos_00001", "Índices"),
        ("Tabelas", "pedidos_00001"),
        ("public", "Tabelas"),
        ("Esquemas", "public"),
        ("db", "Esquemas"),
        ("Bancos de dados", "db"),
    ] {
        assert!(screen.has(child), "{child} should start visible");
        draw(screen.click_arrow(branch), "_pk");
        screen = draw(vec![], "_pk");
        assert!(screen.has(branch));
        assert!(
            !screen.has(child),
            "collapsing {branch} should hide {child}"
        );
        assert!(!screen.has("Nenhum objeto encontrado"));
        draw(screen.click_arrow(branch), "_pk");
        screen = draw(vec![], "_pk");
        assert!(
            screen.has(child),
            "reopening {branch} should reveal {child}"
        );
    }

    draw(screen.click_arrow("Índices"), "_pk");
    draw(vec![], "pedidos_pk");
    assert!(draw(vec![], "pedidos_pk").has("pedidos_pk"));
    let cleared = draw(vec![], "");
    assert!(cleared.has("pedidos_00001"));
    assert!(!cleared.has("pedidos_pk"));
    assert_eq!(tree.expansion(), &original_expansion);
}

#[test]
fn mixed_groups_preserve_positions_after_expansion_collapse_and_filter() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(7);
    for i in [2, 4] {
        catalog.schemas[0].objects[i].kind = ObjectKind::View;
    }
    let mut tree = tables_open();
    let mut now = 0.;
    let mut draw = |events, filter: &str| {
        now += 1.;
        frame(&ctx, &mut tree, &catalog, now, 0., filter, events)
    };
    let mut screen = draw(vec![], "");
    assert!(!screen.has("pedidos_00003"));
    for (label, show_column) in [
        ("pedidos_00004", false),
        ("Colunas", true),
        ("pedidos_00004", false),
        ("Views", false),
        ("pedidos_00005", false),
        ("Colunas", true),
    ] {
        draw(screen.click_arrow(label), "");
        screen = draw(vec![], "");
        assert_eq!(screen.has("código"), show_column);
    }
    let order: Vec<_> = screen
        .text
        .iter()
        .filter_map(|(s, _)| s.strip_prefix("pedidos_"))
        .collect();
    assert_eq!(
        order,
        [
            "00001", "00002", "00004", "00006", "00007", "00003", "00005"
        ]
    );
    draw(vec![], "00004");
    let filtered = draw(vec![], "00004");
    assert!(filtered.has("pedidos_00004") && !filtered.has("código"));
    let cleared = draw(vec![], "");
    assert!(cleared.has("pedidos_00005") && cleared.has("código"));
}

#[test]
fn debounce_defers_full_search_and_clearing_restores_collapsed_groups() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut catalog = catalog(2);
    catalog.partial = Some([CatalogScope::Roots, CatalogScope::Names].into());
    let mut tree = tables_open();
    let collapsed = Id::unique(("schema", "public"))
        .with(ObjectKind::Table)
        .value();
    let mut nodes = tree.expansion().clone();
    nodes.remove(&collapsed);
    tree.restore_expansion(nodes.clone());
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
    assert_eq!(tree.expansion(), &nodes);
}

#[test]
fn oracle_filter_loads_identities_and_only_visible_matching_children() {
    for legacy in [false, true] {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut tree = tables_open();
        let mut snapshot = Catalog {
            engine: Engine::Oracle,
            oracle_legacy: legacy,
            partial: Some([CatalogScope::Roots].into()),
            ..catalog(0)
        };
        frame(&ctx, &mut tree, &snapshot, 0., 0., "CÓD", vec![]);
        frame(&ctx, &mut tree, &snapshot, 0.2, 0., "CÓD", vec![]);
        assert_eq!(tree.request(), Some(&CatalogScope::Names));
        assert_eq!(tree.search_scope(&snapshot), Some(CatalogScope::Names));
        let mut names = catalog(10_000);
        for object in &mut names.schemas[0].objects {
            object.columns.clear();
        }
        let mut procedure = names.schemas[0].objects[0].clone();
        procedure.kind = ObjectKind::Procedure;
        procedure.name = "CÓDIGO".into();
        names.schemas.push(Schema {
            name: "routines".into(),
            objects: vec![procedure],
        });
        names.field_types.push(database::FieldType {
            name: "VARCHAR2".into(),
            ..Default::default()
        });
        snapshot.merge(CatalogScope::Names, names);
        assert_eq!(snapshot.field_types[0].name, "VARCHAR2");
        tree.invalidate_catalog();
        let initial = frame(&ctx, &mut tree, &snapshot, 0.3, 0., "CÓD", vec![]);
        assert!(initial.has("CÓDIGO"));
        let search = CatalogScope::Search("cód".into(), vec!["public".into()]);
        assert_eq!(tree.request(), Some(&search));
        assert_eq!(tree.search_scope(&snapshot), Some(search.clone()));

        let mut matches = Catalog::default();
        matches.search_parents.get_or_insert_default().insert(
            "public".into(),
            (1..=10_000).map(|i| format!("pedidos_{i:05}")).collect(),
        );
        snapshot.merge(search.clone(), matches);
        assert_eq!(tree.search_scope(&snapshot), Some(CatalogScope::Sections));
        tree.invalidate_catalog();
        frame(&ctx, &mut tree, &snapshot, 0.4, 0., "CÓD", vec![]);
        assert_eq!(tree.request(), Some(&CatalogScope::Sections));
        snapshot.merge(CatalogScope::Sections, Catalog::default());
        assert_eq!(tree.search_scope(&snapshot), None);
        tree.invalidate_catalog();
        let matches = frame(&ctx, &mut tree, &snapshot, 0.5, 0., "CÓD", vec![]);
        assert!(matches.has("pedidos_00001") && !matches.has("pedidos_10000"));
        let details = tree.request().cloned().unwrap();
        assert!(matches!(
            details,
            CatalogScope::Object(_, ObjectKind::Table, 1, _)
        ));
        assert!(!snapshot.loaded(&details));
        snapshot.merge(details, catalog(1));
        tree.invalidate_catalog();
        let loaded = frame(&ctx, &mut tree, &snapshot, 0.6, 0., "CÓD", vec![]);
        assert!(loaded.has("código"));
        frame(&ctx, &mut tree, &snapshot, 0.7, 160_000., "CÓD", vec![]);
        assert!(matches!(
            tree.request(),
            Some(CatalogScope::Object(_, _, 3_990..=4_010, _))
        ));

        frame(&ctx, &mut tree, &snapshot, 1., 0., "XYZ", vec![]);
        assert_eq!(tree.request(), None);
        let new_filter = frame(&ctx, &mut tree, &snapshot, 1.3, 0., "XYZ", vec![]);
        assert!(!new_filter.has("pedidos_00001"));
        let empty = CatalogScope::Search("xyz".into(), vec!["public".into()]);
        assert_eq!(tree.request(), Some(&empty));
        snapshot.merge(empty.clone(), Catalog::default());
        assert!(!snapshot.loaded(&search) && snapshot.loaded(&empty));
        tree.invalidate_catalog();
        let done = frame(&ctx, &mut tree, &snapshot, 1.4, 0., "XYZ", vec![]);
        assert!(done.has("Nenhum objeto encontrado"));
        assert_eq!(tree.request(), None);
        snapshot.merge(CatalogScope::Names, catalog(1));
        assert!(!snapshot.loaded(&empty) && snapshot.search_parents.is_none());
    }
}

#[test]
fn oracle_manual_refresh_respects_user_expansion_and_pending_viewport() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut tree = tables_open();
    let mut snapshot = Catalog {
        engine: Engine::Oracle,
        oracle_legacy: true,
        partial: Some([CatalogScope::Roots].into()),
        ..catalog(0)
    };
    let group = |kind| CatalogScope::Group("public".into(), kind);
    let tables = group(ObjectKind::Table);
    assert!(tree.expanded_scopes("db", &snapshot).is_empty());
    snapshot.merge(tables.clone(), catalog(0));
    assert_eq!(
        tree.expanded_scopes("db", &snapshot),
        std::slice::from_ref(&tables)
    );
    snapshot.merge(tables.clone(), catalog(3_000));
    let views = group(ObjectKind::View);
    snapshot.merge(views.clone(), catalog(0));
    let detail = |id| {
        CatalogScope::Object(
            "public".into(),
            ObjectKind::Table,
            id,
            format!("pedidos_{id:05}"),
        )
    };
    snapshot.partial.as_mut().unwrap().insert(detail(2_000));
    let schema = Id::unique(("schema", "public"));
    let table = schema.with(ObjectKind::Table);
    let mut expanded = tree.expansion().clone();
    for id in [2_u32, 2_000, 2_999] {
        expanded.insert(table.with(id).value(), table.value());
    }
    for kind in [ObjectKind::View, ObjectKind::Index] {
        expanded.insert(schema.with(kind).value(), schema.value());
    }
    tree.restore_expansion(expanded.clone());
    frame(&ctx, &mut tree, &snapshot, 0., 0., "", vec![]);
    assert_eq!(
        tree.expanded_scopes("db", &snapshot),
        [tables, views.clone(), detail(2), detail(2_000)]
    );
    expanded.remove(&table.value());
    tree.restore_expansion(expanded.clone());
    assert_eq!(tree.expanded_scopes("db", &snapshot), [views]);
    expanded.remove(&schema.value());
    tree.restore_expansion(expanded);
    assert!(tree.expanded_scopes("db", &snapshot).is_empty());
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
        let mut tree = tables_open();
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
            names.click_arrow("pedidos_00002"),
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
        assert!(loaded.has("Colunas") && !loaded.has("código"));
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
    let mut tree = tables_open();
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
    assert_eq!(tree.expansion(), tables_open().expansion());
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
    let mut tree = tables_open();
    let mut nodes = tree.expansion().clone();
    let root = Id::unique("server");
    nodes.extend([
        (packages.value(), Id::unique(("schema", "public")).value()),
        (package.value(), packages.value()),
        (package.with("procedures").value(), package.value()),
        (root.with("info").value(), root.value()),
    ]);
    tree.restore_expansion(nodes);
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
    let mut tree = tables_open();
    let tables = Id::unique(("schema", "public")).with(ObjectKind::Table);
    let mut nodes = tree.expansion().clone();
    nodes.extend((1..=2_000_u32).map(|oid| (tables.with(oid).value(), tables.value())));
    tree.restore_expansion(nodes);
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
    let mut tree = tables_open();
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
