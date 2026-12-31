use super::*;
use egui::{Context, Modifiers, RawInput};
fn sample() -> ResultSet {
    ResultSet {
        columns: vec!["Schema".into(), "Tabela".into(), "Linhas".into()],
        column_types: vec!["text".into(), "text".into(), "numeric".into()],
        rows: [
            ["a", "Ação", "10"],
            ["a", "AÇÃO", "2"],
            ["B", "café", "1000000000000000001"],
            ["café", "", "1000000000000000000"],
        ]
        .into_iter()
        .map(|r| r.into_iter().map(|v| Some(v.to_owned())).collect())
        .chain([vec![None, None, None]])
        .collect(),
        ..Default::default()
    }
}
fn rule(grid: &mut DataGrid, set: &ResultSet, col: Option<usize>, op: Op, value: &str) {
    let bar = grid.report.get_or_insert_with(Default::default);
    bar.input = Input {
        column: col,
        op,
        value: value.into(),
    };
    bar.pending = true;
    grid.prepare(set);
}

#[test]
fn case_insensitive_expressions_and_case_sensitive_links() {
    let mut grid = DataGrid::default();
    let set = sample();
    for (col, op, text, expected) in [
        (None, Op::Contains, "CAFÉ", vec![2, 3]),
        (Some(1), Op::Contains, "É", vec![2]),
        (Some(1), Op::Equal, "ação", vec![0, 1]),
        (Some(1), Op::Different, "ação", vec![2, 3]),
        (Some(1), Op::Starts, "aÇ", vec![0, 1]),
        (Some(1), Op::Null, "", vec![4]),
        (Some(1), Op::NotNull, "", vec![0, 1, 2, 3]),
        (Some(2), Op::AtLeast, "1000000000000000001", vec![2]),
        (Some(2), Op::AtMost, "10", vec![0, 1]),
        (Some(0), Op::AtLeast, "B", vec![2, 3]),
    ] {
        rule(&mut grid, &set, col, op, text);
        assert_eq!(grid.order.to_vec(), expected, "{}", op.label());
        assert_eq!(grid.visible_count(), expected.len());
    }
    grid.set_report_filter(Some(1), "AÇÃO", true);
    grid.prepare(&set);
    assert_eq!(grid.order.to_vec(), [1]);
    grid.set_report_filter(None, "", false);
    grid.prepare(&set);
    assert_eq!(grid.visible_count(), 5);
    assert!(!grid.has_report_filter());
}

#[test]
fn selection_tracks_physical_rows_including_ctrl_holes_and_clears_when_hidden() {
    let mut grid = DataGrid::default();
    let set = sample();
    grid.set_report_filter(Some(1), "ação", false);
    grid.prepare(&set);
    grid.select((0, 0), false);
    grid.pick((1, 1), Axis::Cell, false, true);
    grid.sort(&set, 2);
    assert_eq!(grid.selected_row(), Some(1));
    assert!(grid.in_range(0, 1) && grid.in_range(1, 0));
    assert!(!grid.in_range(0, 0) && !grid.in_range(1, 1));
    grid.set_report_filter(None, "", false);
    grid.prepare(&set);
    assert_eq!(grid.selected_row(), Some(1));
    assert_eq!(grid.selection.count, 2);
    grid.set_report_filter(Some(1), "Ação", true);
    grid.prepare(&set);
    assert_eq!(grid.selected_row(), None);
    assert_eq!(grid.selection.count, 0);
    assert!(!grid.select_report_row(1));
    assert!(grid.select_report_row(0));
}

#[test]
fn navigation_preserves_masks_filter_and_sort_without_retaining_rows() {
    let mut grid = DataGrid::default();
    let mut set = sample();
    grid.set_report_filter(Some(1), "ação", false);
    grid.prepare(&set);
    grid.sort(&set, 2);
    grid.set_masked(0, true);
    assert!(grid.select_report_row(1));
    assert_eq!(grid.selected_row(), Some(1));
    let mut view = grid.report_view();
    set.rows[0][2] = Some("1".into());
    grid.refresh_same_columns();
    grid.prepare(&set);
    assert_eq!(grid.selected_row(), None);
    assert_eq!(grid.order.to_vec(), [0, 1]);
    assert!(grid.is_masked(0));
    grid.set_masked(2, true);
    view.with_masks_from(&grid.report_view());
    let mut other = DataGrid::default();
    other.restore_report_view(view);
    other.prepare(&set);
    assert!(other.is_masked(0) && other.is_masked(2));
    assert_eq!(other.order.to_vec(), [0, 1]);
    other.append(
        &mut set,
        vec![
            vec![Some("a".into()), Some("ação".into()), Some("0".into())],
            vec![None, None, None],
        ],
    );
    assert_eq!(other.order.to_vec(), [5, 0, 1]);
    other.refresh_same_columns();
    set.rows.truncate(1);
    other.prepare(&set);
    assert!(other.is_masked(0) && other.is_masked(2));
    assert_eq!(other.order.to_vec(), [0]);
}

#[test]
fn large_reports_converge_and_unchanged_frames_do_not_restart_the_scan() {
    let set = ResultSet {
        columns: vec!["nome".into()],
        rows: (0..20_000).map(|n| vec![Some(n.to_string())]).collect(),
        ..Default::default()
    };
    let mut grid = DataGrid::default();
    let ctx = Context::default();
    grid.set_report_filter(Some(0), "101", false);
    assert!(!grid.report_ready());
    grid.prepare(&set);
    assert!(grid.ordering.is_some());
    assert!(!grid.report_ready());
    assert_eq!(grid.visible_count(), 0);
    assert!(!grid.select_report_row(101));
    let start = std::time::Instant::now();
    while grid.ordering.is_some() {
        grid.prepare(&set);
        grid.advance_order(&ctx, &set);
        assert!(start.elapsed().as_secs() < 5);
    }
    assert_eq!(grid.selected_row(), Some(101));
    assert!(grid.report_ready());
    for _ in 0..5 {
        grid.prepare(&set);
        assert!(grid.ordering.is_none());
        assert_eq!(grid.selected_row(), Some(101));
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn masking_preserves_live_export_scope_without_copying_the_input_to_history() {
    let set = sample();
    let mut grid = DataGrid::default();
    grid.set_report_filter(Some(1), "ação", false);
    grid.prepare(&set);
    grid.select((0, 1), false);
    let mut previous = grid.report_view();
    grid.set_masked(1, true);
    assert!(grid.report_ready());
    assert_eq!(grid.order.to_vec(), [0, 1]);
    assert_eq!(grid.selected_row(), Some(0));
    let mut out = vec![];
    grid.write_csv(&set, CsvScope::Selection, false, &mut out, || Ok(()))
        .unwrap();
    assert_eq!(out, b"****\r\n");
    let latest = grid.report_view();
    previous.with_masks_from(&latest);
    for view in [latest, previous] {
        assert!(view.input.value.is_empty());
        assert!(view.input.op == Op::Protected);
        let mut next = DataGrid::default();
        next.restore_report_view(view);
        next.prepare(&set);
        assert!(next.has_report_filter());
        assert_eq!(next.visible_count(), 0);
        // A new link still resolves the exact key in the masked destination.
        next.set_report_filter(Some(1), "AÇÃO", true);
        let ctx = Context::default();
        theme::install(&ctx);
        let out = ctx.run_ui(Default::default(), |ui| next.report_filter(ui, &set));
        assert_eq!(next.order.to_vec(), [1]);
        assert!(next.report_view().input.value.is_empty());
        let labels = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(s) => Some(s.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            labels.iter().any(|s| s.contains("valor oculto")),
            "{labels:?}"
        );
        assert!(labels.iter().all(|s| !s.contains("AÇÃO")));
        out.drop_without_applying_deltas();
        next.set_report_filter(None, "", false);
        next.prepare(&set);
        assert_eq!(next.visible_count(), 5);
    }
}

#[test]
fn masked_value_shortcut_cannot_fill_the_search_box() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut keys = shortcuts::Bindings::default();
    keys.set(Action::GridMatch, vec!["F6".parse().unwrap()]);
    shortcuts::install(&ctx, keys);
    let mut grid = DataGrid::default();
    let set = sample();
    let render = |grid: &mut DataGrid, events| {
        ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                grid.report_filter(ui, &set);
                grid.show_report(ui, &set, &[], |_, _| false);
            },
        )
        .drop_without_applying_deltas();
    };
    render(&mut grid, vec![]);
    grid.select((0, 1), false);
    ctx.memory_mut(|m| m.request_focus(grid.focus_id.unwrap()));
    grid.set_masked(1, true);
    render(&mut grid, vec![key(Key::F6, Modifiers::NONE)]);
    assert!(!grid.has_report_filter());
    assert_eq!(grid.visible_count(), 5);
    grid.set_masked(1, false);
    render(&mut grid, vec![key(Key::F6, Modifiers::NONE)]);
    assert_eq!(grid.order.to_vec(), [0]);
    assert_eq!(grid.report_view().input.value, "Ação");
}

#[test]
fn compact_export_status_shows_result_and_closes_at_420px() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut grid = DataGrid::default();
    let draw = |grid: &mut DataGrid, events| {
        let frame = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(420., 200.))),
                events,
                ..Default::default()
            },
            |ui| {
                grid.report_status(ui);
                assert!(ui.min_rect().right() <= 420.0);
                assert!(ui.min_rect().height() <= 34.);
            },
        );
        let shapes = frame
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        frame.drop_without_applying_deltas();
        shapes
    };
    grid.exported(2);
    let shapes = draw(&mut grid, vec![]);
    assert!(shapes.iter().any(|(label, _)| label.contains("2 linhas")));
    let pos = shapes
        .iter()
        .find(|(label, _)| *label == char::from(Icon::X).to_string())
        .unwrap()
        .1;
    for pressed in [true, false] {
        draw(
            &mut grid,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert!(grid.status.is_none());
    grid.failed(format!("Falha {}\nDetalhes", "arquivo ".repeat(120)), false);
    let shapes = draw(&mut grid, vec![]);
    assert!(shapes.iter().any(|(label, _)| label.contains("Falha")));
    assert!(shapes.iter().all(|(label, _)| !label.contains("Detalhes")));
}

#[test]
fn ctrl_f_does_not_consume_modal_keys_or_lose_focus_on_navigation() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut grid = DataGrid::default();
    let set = sample();
    let frame = |grid: &mut DataGrid, events: Vec<Event>, modal: bool, restore: bool| {
        let expect_key = modal && !events.is_empty();
        ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                if modal {
                    egui::Modal::new(egui::Id::unique("test-filter-dialog")).show(ui.ctx(), |ui| {
                        ui.label("Exportar");
                    });
                }
                grid.report_filter(ui, &set);
                if expect_key {
                    assert!(ui.input(|i| i.key_pressed(Key::F)));
                }
                if restore {
                    assert!(grid.select_report_row(0));
                }
                grid.show_report(ui, &set, &[], |_, _| false);
            },
        )
        .drop_without_applying_deltas();
    };
    frame(&mut grid, vec![], true, false);
    frame(&mut grid, vec![key(Key::F, Modifiers::CTRL)], true, false);
    assert!(ctx.memory(|m| m.focused().is_none()));
    frame(&mut grid, vec![], false, false);
    frame(&mut grid, vec![key(Key::F, Modifiers::CTRL)], false, true);
    assert!(!grid.has_focus(&ctx));
    frame(&mut grid, vec![Event::Text("AÇÃO".into())], false, false);
    assert_eq!(grid.order.to_vec(), [0, 1]);
    assert_eq!(grid.selected_row(), Some(0));
}

#[test]
fn compact_bar_ctrl_f_and_configured_enter_send_physical_rows() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut set = sample();
    set.columns[1] = "Coluna comprida com espaços e caracteres UTF-8 ".repeat(8);
    let mut grid = DataGrid::default();
    grid.set_report_filter(Some(1), "ação", false);
    let render = |grid: &mut DataGrid, events: Vec<Event>| {
        let mut opened = None;
        ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(420., 330.))),
                events,
                ..Default::default()
            },
            |ui| {
                let right = ui.max_rect().right();
                grid.report_filter(ui, &set);
                assert!(
                    ui.min_rect().right() <= right + 1.,
                    "barra excedeu a área disponível {} > {right}",
                    ui.min_rect().right()
                );
                grid.show_report(ui, &set, &[0, 1], |row, col| {
                    opened = Some((row, col));
                    true
                });
            },
        )
        .drop_without_applying_deltas();
        opened
    };
    render(&mut grid, vec![]);
    grid.sort(&set, 2);
    grid.select((0, 1), false);
    ctx.memory_mut(|m| m.request_focus(grid.focus_id.unwrap()));
    assert_eq!(
        render(&mut grid, vec![key(Key::Enter, Modifiers::NONE)]),
        Some((1, 1))
    );
    grid.select((0, 0), false);
    assert_eq!(
        render(&mut grid, vec![key(Key::Enter, Modifiers::NONE)]),
        Some((1, 0))
    );
    assert!(grid.detail_page.is_none());
    render(&mut grid, vec![key(Key::F, Modifiers::CTRL)]);
    assert!(!grid.has_focus(&ctx));
    render(&mut grid, vec![Event::Text("x".into())]);
    assert_eq!(grid.visible_count(), 0);
    assert!(grid.selected_row().is_none());
}

#[test]
fn report_menu_opens_the_clicked_physical_cell_inside_a_larger_selection() {
    let ctx = Context::default();
    theme::install(&ctx);
    let set = sample();
    let mut grid = DataGrid::default();
    grid.set_report_filter(Some(1), "ação", false);
    let opened = std::cell::Cell::new(None);
    let render = |grid: &mut DataGrid, events| {
        let mut accent = Color32::TRANSPARENT;
        let frame = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(590., 400.))),
                events,
                ..Default::default()
            },
            |ui| {
                accent = Palette::for_ui(ui).accent;
                grid.show_report(ui, &set, &[0, 1], |row, col| {
                    opened.set(Some((row, col)));
                    true
                });
            },
        );
        (frame, accent)
    };
    let click = |grid: &mut DataGrid, pos, button| {
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        render(grid, events).0.drop_without_applying_deltas();
    };
    render(&mut grid, vec![]).0.drop_without_applying_deltas();
    grid.sort(&set, 2);
    grid.select((0, 0), false);
    grid.select((1, 2), true);
    let (frame, _) = render(&mut grid, vec![]);
    let pos = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "AÇÃO" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap();
    frame.drop_without_applying_deltas();
    let (frame, accent) = render(&mut grid, vec![Event::PointerMoved(pos)]);
    assert_eq!(frame.platform_output.cursor_icon, CursorIcon::PointingHand);
    assert!(
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::Shape::Text(t)
        if t.galley.text()=="AÇÃO" && t.galley.job.sections[0].format.color==accent))
    );
    frame.drop_without_applying_deltas();
    click(&mut grid, pos, egui::PointerButton::Secondary);
    let frame = render(&mut grid, vec![]).0;
    let open = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Abrir objeto" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap();
    frame.drop_without_applying_deltas();
    click(&mut grid, open, egui::PointerButton::Primary);
    assert_eq!(opened.get(), Some((1, 1)));
}

#[test]
fn double_click_opens_the_configured_column_and_other_cells_keep_the_viewer() {
    for (col, should_open) in [(0, false), (1, true)] {
        let ctx = Context::default();
        theme::install(&ctx);
        let set = sample();
        let mut grid = DataGrid::default();
        grid.set_report_filter(Some(1), "AÇÃO", true);
        let mut opened = None;
        let mut draw = |grid: &mut DataGrid, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(420., 330.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    grid.show_report(ui, &set, &[1], |row, col| {
                        opened = Some((row, col));
                        true
                    })
                },
            )
            .drop_without_applying_deltas();
        };
        draw(&mut grid, vec![]);
        let pos = pos2(GUTTER + grid.edges[col] + 15., HEADER + 10.);
        for pressed in [true, false, true, false] {
            draw(
                &mut grid,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(opened, should_open.then_some((1, 1)));
        assert_eq!(grid.detail_page.is_some(), !should_open);
    }
}
