use super::*;
use crate::selection::Axis;

fn one(value: &str) -> Vec<Option<String>> {
    vec![Some(value.into())]
}

fn numbers(rows: Vec<Vec<Option<String>>>) -> (DataGrid, ResultSet) {
    let set = ResultSet {
        columns: vec!["id".into()],
        column_types: vec!["numeric".into()],
        rows,
        ..Default::default()
    };
    let mut grid = DataGrid::default();
    grid.prepare(&set);
    (grid, set)
}

fn advance_until(grid: &mut DataGrid, set: &ResultSet, done: impl Fn(&DataGrid) -> bool) {
    let ctx = Context::default();
    let start = Instant::now();
    while !done(grid) {
        grid.advance_order(&ctx, set);
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn unfiltered_results_keep_only_a_count_across_pages_and_after_filtering() {
    let (mut grid, mut set) = numbers(vec![one("1"), one("2")]);
    assert_eq!(grid.order, RowOrder::Natural(2));
    grid.search = "2".into();
    grid.reorder(&set);
    assert_eq!(grid.order, RowOrder::Indexed(vec![1]));
    grid.search.clear();
    grid.reorder(&set);
    grid.select((1, 0), false);
    grid.append(&mut set, vec![vec![None]; 50_000]);
    assert_eq!(grid.order, RowOrder::Natural(50_002));
    assert_eq!(grid.selected_row(), Some(1));
    grid.select((50_001, 0), false);
    assert_eq!(grid.selected_row(), Some(50_001));
    assert_eq!(grid.selection_text(&set, false, '\t'), "NULL");
    assert_eq!(grid.csv_count(crate::CsvScope::Visible), 50_002);
}

#[test]
fn equal_text_and_nulls_follow_sql_order_in_both_directions() {
    let (mut grid, set) = numbers(vec![one("b"), vec![None], one("a"), one("b"), vec![None]]);
    grid.sort(&set, 0);
    assert_eq!(grid.order.to_vec(), [2, 0, 3, 1, 4]);
    grid.sort(&set, 0);
    assert_eq!(grid.order.to_vec(), [1, 4, 0, 3, 2]);
}

#[test]
fn cursor_merge_is_stable_for_nulls_equal_decimals_and_incomplete_input() {
    for direction in [Direction::Ascending, Direction::Descending] {
        let (mut grid, mut set) = numbers(vec![one("12"), one("2"), vec![None], one("2.0")]);
        grid.sorting = Some((0, direction));
        grid.reorder(&set);
        let mut reference = DataGrid {
            sorting: grid.sorting,
            ..Default::default()
        };
        for batch in [
            vec![one("2.00"), one("-5"), vec![None], one("1.2e1")],
            vec![one("1.2."), one("12"), vec![None]],
            vec![one("2.1"), one("2.05"), one("3")],
        ] {
            grid.append(&mut set, batch);
            reference.reorder(&set);
            assert_eq!(grid.order, reference.order);
        }
        assert!(!grid.numeric_sort);
    }
}

#[test]
fn sorted_cursor_merge_keeps_physical_selection_and_ctrl_holes() {
    let (mut grid, mut set) = numbers(vec![one("9"), one("4"), one("7")]);
    grid.sort(&set, 0);
    grid.select_all();
    grid.append(&mut set, vec![one("5"), one("1")]);
    assert_eq!(grid.selected_row(), Some(0));
    assert_eq!(grid.selection_text(&set, false, '\t'), "4\n7\n9");
    assert!(!grid.in_range(2, 0));
    grid.pick((3, 0), Axis::Cell, false, true);
    grid.append(&mut set, vec![one("2"), one("8"), one("8.1")]);
    assert_eq!(grid.selection_text(&set, false, '\t'), "4\n9");
    assert!(grid.in_range(2, 0));
    assert!(!grid.in_range(4, 0));
    assert!(grid.in_range(7, 0));
    grid.pick((2, 0), Axis::Cell, true, false);
    assert_eq!(grid.selection_text(&set, false, '\t'), "9");
}

#[test]
fn pages_received_during_a_large_merge_keep_order_and_selection() {
    let (mut grid, mut set) = numbers(
        (0..=DIRECT_ROWS)
            .map(|index| one(&(index * 2).to_string()))
            .collect(),
    );
    grid.sort(&set, 0);
    advance_until(&mut grid, &set, |grid| grid.ordering.is_none());
    grid.pick((3, 0), Axis::Cell, false, false);

    grid.append(
        &mut set,
        (0..128).map(|i| one(&(i * 2 + 1).to_string())).collect(),
    );
    assert!(matches!(grid.ordering, Some(Task::Merge(_))));
    grid.append(&mut set, vec![one("-1")]);
    assert_eq!(grid.selected_row(), Some(3));
    advance_until(&mut grid, &set, |grid| grid.ordering.is_none());

    assert_eq!(grid.order.len(), set.rows.len());
    assert_eq!(grid.order.row(0), set.rows.len() - 1);
    assert_eq!(grid.order.row(7), 3);
    assert!(grid.in_range(7, 0));
    assert!(!grid.in_range(3, 0));
}

#[test]
fn later_search_discards_pending_reply_and_preserves_unicode_and_null_semantics() {
    let (mut grid, mut set) = numbers((0..DIRECT_ROWS + 1).map(|i| one(&i.to_string())).collect());
    grid.sort(&set, 0);
    advance_until(&mut grid, &set, |g| {
        matches!(g.ordering, Some(Task::Sort(_)))
    });
    grid.append(&mut set, vec![one("CAFÉ"), vec![None]]);
    let ctx = Context::default();
    grid.search = " null ".into();
    grid.search_changed(&ctx, &set);
    let Some(Task::Scan(scan)) = &mut grid.ordering else {
        panic!()
    };
    scan.ready = Instant::now() + Duration::from_secs(60);
    grid.advance_order(&ctx, &set);
    assert!(matches!(&grid.ordering, Some(Task::Scan(scan)) if scan.next == 0));
    grid.search = "café".into();
    grid.reorder(&set);
    advance_until(&mut grid, &set, |g| g.ordering.is_none());
    assert_eq!(grid.order.to_vec(), [DIRECT_ROWS + 1]);
    grid.search = "null".into();
    grid.reorder(&set);
    advance_until(&mut grid, &set, |g| g.ordering.is_none());
    assert_eq!(grid.order.to_vec(), [DIRECT_ROWS + 2]);
    grid.append(&mut set, vec![one("x"), one("NULL"), vec![None]]);
    // Literal NULL makes a previously all-null numeric subset a text view.
    advance_until(&mut grid, &set, |g| g.ordering.is_none());
    assert_eq!(
        grid.order.to_vec(),
        [DIRECT_ROWS + 4, DIRECT_ROWS + 2, DIRECT_ROWS + 5]
    );
}

#[test]
fn pages_delivered_while_worker_runs_merge_into_the_returned_order() {
    let (mut grid, mut set) = numbers(
        (0..=DIRECT_ROWS)
            .rev()
            .map(|i| one(&i.to_string()))
            .collect(),
    );
    grid.sort(&set, 0);
    advance_until(&mut grid, &set, |g| {
        matches!(g.ordering, Some(Task::Sort(_)))
    });
    grid.append(&mut set, vec![one("-1"), one("0"), vec![None]]);
    advance_until(&mut grid, &set, |g| g.ordering.is_none());
    assert_eq!(grid.order.len(), set.rows.len());
    assert_eq!(
        grid.order.to_vec()[..3],
        [DIRECT_ROWS + 1, DIRECT_ROWS, DIRECT_ROWS + 2]
    );
    assert_eq!(grid.order.to_vec().last(), Some(&(DIRECT_ROWS + 3)));
    assert!(grid.numeric_sort);
}

#[test]
fn waiting_for_worker_does_not_repaint_and_closing_invalidates_queued_work() {
    let (mut grid, set) = numbers(vec![one("2"), one("1")]);
    let (sender, reply) = mpsc::sync_channel(1);
    let alive = Arc::new(());
    let queued = Arc::downgrade(&alive);
    grid.ordering = Some(Task::Sort(PendingSort {
        reply,
        _alive: alive,
    }));
    let ctx = Context::default();
    let (wake, wakes) = mpsc::channel();
    ctx.set_repaint_observer(move |info| {
        let _ = wake.send(info.delay);
    });
    for _ in 0..16 {
        grid.advance_order(&ctx, &set);
    }
    assert!(wakes.try_recv().is_err());
    assert_eq!(queued.strong_count(), 1);
    drop(grid);
    assert_eq!(queued.strong_count(), 0);
    assert!(sender.send((vec![1, 0], true, 2)).is_err());
}

#[test]
fn pages_received_before_and_after_detail_closes_merge_once_and_keep_the_selection() {
    let (mut grid, mut set) = numbers(vec![one("5"), one("1")]);
    grid.sort(&set, 0);
    grid.select((1, 0), false);
    grid.detail_page = Some(0);
    grid.append(&mut set, vec![one("2")]);
    grid.prepare(&set);
    assert_eq!(grid.order.to_vec(), [1, 0]);
    grid.detail_page = None;
    grid.append(&mut set, vec![one("3")]);
    grid.prepare(&set);
    assert_eq!(grid.order.to_vec(), [1, 2, 3, 0]);
    assert_eq!(grid.selected_row(), Some(0));
    assert_eq!(grid.selected, Some((3, 0)));
}

#[test]
fn wide_filtered_pages_scan_only_the_tail_and_preserve_selection_while_more_arrive() {
    let mut grid = DataGrid::default();
    let row = |value: &str| {
        let mut row = vec![None; 64];
        row[63] = Some(value.into());
        row
    };
    let mut set = ResultSet {
        columns: vec!["x".into(); 64],
        rows: vec![row("no"), row("yes")],
        ..Default::default()
    };
    grid.prepare(&set);
    grid.search = "yes".into();
    grid.reorder(&set);
    grid.select((0, 63), false);
    grid.append(&mut set, vec![row("no"); 1000]);
    assert!(matches!(grid.ordering.as_ref(), Some(Task::Scan(scan)) if scan.next == 2));
    grid.append(&mut set, vec![row("YES")]);
    advance_until(&mut grid, &set, |g| g.ordering.is_none());
    assert_eq!(grid.order.to_vec(), [1, 1002]);
    assert_eq!(grid.selected_row(), Some(1));
}
