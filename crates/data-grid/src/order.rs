//! The UI owns editable rows. Scan them in short slices, then send only the
//! projected sort column and physical row indices to a single sleeping worker.
#[cfg(test)]
mod tests;
use super::{DataGrid, DeferredOrder, Direction, ResultSet, Selection, numeric};
use egui::Context;
use std::{
    cmp::Ordering,
    sync::{Arc, LazyLock, Weak, mpsc},
    time::{Duration, Instant},
};

const DIRECT_ROWS: usize = 8192;
const DIRECT_CELLS: usize = 32_768;
const SCAN_SLICE: Duration = Duration::from_millis(2);

/// SQL order needs only a count. Build physical indices for local filters and sorts.
#[derive(Debug, PartialEq)]
pub(super) enum RowOrder {
    Natural(usize),
    Indexed(Vec<usize>),
}

impl Default for RowOrder {
    fn default() -> Self {
        Self::Natural(0)
    }
}

impl RowOrder {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Natural(n) => *n,
            Self::Indexed(rows) => rows.len(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn row(&self, index: usize) -> usize {
        match self {
            Self::Natural(n) => {
                debug_assert!(index < *n);
                index
            }
            Self::Indexed(rows) => rows[index],
        }
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        (0..self.len()).map(|i| self.row(i))
    }

    #[cfg(test)]
    pub(super) fn to_vec(&self) -> Vec<usize> {
        self.iter().collect()
    }
}

#[derive(Default)]
struct Filter {
    needle: String,
    scratch: String,
    report: Option<super::report::Criterion>,
}

impl Filter {
    fn new(search: &str, report: Option<&super::report::FilterBar>) -> Self {
        Self {
            needle: search.trim().to_lowercase(),
            report: report.and_then(|bar| bar.criterion.clone()),
            ..Self::default()
        }
    }

    fn matches(&mut self, row: &[Option<String>], exact: &Option<(usize, Option<String>)>) -> bool {
        exact.as_ref().is_none_or(|(c, value)| row[*c] == *value)
            && self
                .report
                .as_ref()
                .is_none_or(|rule| rule.matches(row, &mut self.scratch))
            && (self.needle.is_empty()
                || row.iter().any(|cell| {
                    let text = cell.as_deref().unwrap_or("NULL");
                    if !text.is_ascii() {
                        // Preserve Unicode case mappings, including contextual forms.
                        return text.to_lowercase().contains(&self.needle);
                    }
                    if text.len() < self.needle.len() {
                        return false;
                    }
                    self.scratch.clear();
                    self.scratch.push_str(text);
                    self.scratch.make_ascii_lowercase();
                    self.scratch.contains(&self.needle)
                }))
    }
}

fn compare<T: Ord>(a: Option<T>, b: Option<T>, direction: Direction) -> Ordering {
    let order = b.is_some().cmp(&a.is_some()).then_with(|| a.cmp(&b));
    if direction == Direction::Ascending {
        order
    } else {
        order.reverse()
    }
}

/// Compare exact numbers without rounding or allocating a parse tree per
/// comparison. A single incomplete number switches the entire view to text.
fn sort<'a>(
    rows: &mut [usize],
    direction: Direction,
    numeric: bool,
    value: impl Fn(usize) -> Option<&'a str>,
) -> bool {
    if numeric {
        let mut keys = Vec::with_capacity(rows.len());
        for &r in rows.iter() {
            let key = match value(r) {
                Some(v) => {
                    let Some(number) = numeric::parse(v) else {
                        break;
                    };
                    Some(number)
                }
                None => None,
            };
            keys.push((r, key));
        }
        if keys.len() == rows.len() {
            keys.sort_unstable_by(|(a, av), (b, bv)| {
                compare(av.as_ref(), bv.as_ref(), direction).then_with(|| a.cmp(b))
            });
            for (row, (index, _)) in rows.iter_mut().zip(keys) {
                *row = index;
            }
            return true;
        }
    }
    // Break ties in SQL order so that text sorting can run in place too.
    rows.sort_unstable_by(|&a, &b| compare(value(a), value(b), direction).then_with(|| a.cmp(&b)));
    false
}

fn numeric_column(set: &ResultSet, col: usize) -> bool {
    set.column_types
        .get(col)
        .is_none_or(|ty| numeric::supported(ty))
}

#[derive(Default)]
struct Projection {
    text: String,
    // A single end offset plus a null flag replaces a String per row.
    ends: Vec<usize>,
    nulls: Vec<bool>,
}

impl Projection {
    fn push(&mut self, value: Option<&str>) {
        self.text.push_str(value.unwrap_or_default());
        self.ends.push(self.text.len());
        self.nulls.push(value.is_none());
    }

    fn get(&self, row: usize) -> Option<&str> {
        if self.nulls[row] {
            return None;
        }
        let start = if row == 0 { 0 } else { self.ends[row - 1] };
        Some(&self.text[start..self.ends[row]])
    }
}

pub(super) struct Scan {
    next: usize,
    append: bool,
    ready: Instant,
    filter: Filter,
    rows: Vec<usize>,
    keys: Projection,
}

impl Scan {
    fn new(filter: Filter, append_from: Option<usize>) -> Box<Self> {
        Box::new(Self {
            next: append_from.unwrap_or_default(),
            append: append_from.is_some(),
            ready: Instant::now(),
            filter,
            rows: Vec::new(),
            keys: Projection::default(),
        })
    }
}

pub(super) enum Task {
    Scan(Box<Scan>),
    Sort(PendingSort),
    Merge(PageMerge),
}

pub(super) struct PageMerge {
    from: usize,
    through: usize,
    incoming: Option<Vec<usize>>,
    positions: Vec<usize>,
}

pub(super) struct PendingSort {
    reply: mpsc::Receiver<(Vec<usize>, bool, usize)>,
    _alive: Arc<()>,
}

struct SortJob {
    alive: Weak<()>,
    ctx: Context,
    keys: Projection,
    rows: Vec<usize>,
    direction: Direction,
    numeric: bool,
    reply: mpsc::SyncSender<(Vec<usize>, bool, usize)>,
}

// At most one active and one queued operation across the whole application.
// Each request has its own reply channel, dropped on close or a new search.
static SORTER: LazyLock<Option<mpsc::SyncSender<SortJob>>> = LazyLock::new(|| {
    let (sender, jobs) = mpsc::sync_channel::<SortJob>(1);
    std::thread::Builder::new()
        .name("dbear-grid-sort".into())
        .spawn(move || {
            for mut job in jobs {
                // A queued operation may have been superseded while the worker
                // sorted another tab. Its projection is no longer needed.
                if job.alive.strong_count() == 0 {
                    continue;
                }
                let numeric = sort(&mut job.rows, job.direction, job.numeric, |i| {
                    job.keys.get(i)
                });
                if job
                    .reply
                    .send((job.rows, numeric, job.keys.ends.len()))
                    .is_ok()
                {
                    job.ctx.request_repaint();
                }
            }
        })
        .ok()?;
    Some(sender)
});

impl DataGrid {
    fn clear_selection(&mut self) {
        self.selected = None;
        self.selection = Selection::default();
        self.detail_page = None;
    }

    pub(super) fn search_changed(&mut self, ctx: &Context, set: &ResultSet) {
        self.reorder(set);
        if let Some(Task::Scan(scan)) = &mut self.ordering {
            let delay = Duration::from_millis(120);
            scan.ready = Instant::now() + delay;
            ctx.request_repaint_after(delay);
        }
    }

    pub(super) fn reorder(&mut self, set: &ResultSet) {
        self.save_report_selection();
        self.reorder_inner(set);
        self.restore_report_selection();
    }

    fn reorder_inner(&mut self, set: &ResultSet) {
        if self.editor.is_some() {
            self.deferred_order = Some(DeferredOrder::Rebuild);
            return;
        }
        self.deferred_order = None;
        self.view_dirty = false;
        self.clear_selection();
        self.ordering = None;
        let mut filter = Filter::new(&self.search, self.report.as_deref());
        let n = set.rows.len();
        if self.sorting.is_none()
            && self.exact.is_none()
            && filter.needle.is_empty()
            && filter.report.is_none()
        {
            self.order = RowOrder::Natural(n);
            return;
        }
        if n > DIRECT_ROWS
            || ((!filter.needle.is_empty() || filter.report.is_some())
                && n.saturating_mul(set.columns.len()) > DIRECT_CELLS)
        {
            if filter.report.is_some() {
                // Never display an unfiltered projection while a link or
                // restored bookmark is still being evaluated.
                self.order = RowOrder::Indexed(Vec::new());
            }
            self.ordering = Some(Task::Scan(Scan::new(filter, None)));
            return;
        }
        let mut rows = match std::mem::take(&mut self.order) {
            RowOrder::Indexed(rows) => rows,
            RowOrder::Natural(_) => Vec::new(),
        };
        rows.clear();
        rows.extend((0..n).filter(|&r| filter.matches(&set.rows[r], &self.exact)));
        if let Some((col, direction)) = self.sorting {
            self.numeric_sort = sort(&mut rows, direction, numeric_column(set, col), |i| {
                set.rows[i][col].as_deref()
            });
        }
        self.order = RowOrder::Indexed(rows);
    }

    pub(super) fn advance_order(&mut self, ctx: &Context, set: &ResultSet) {
        let updating_report = self.report.is_some() && self.ordering.is_some();
        self.advance_order_inner(ctx, set);
        self.restore_report_selection();
        if updating_report && self.ordering.is_none() {
            if let Some(row) = self
                .report
                .as_mut()
                .and_then(|bar| bar.select_after_scan.take())
            {
                self.select_report_row(row);
            }
            // The report counter was painted before this batch completed.
            ctx.request_repaint();
        }
    }

    fn advance_order_inner(&mut self, ctx: &Context, set: &ResultSet) {
        let Some(task) = self.ordering.take() else {
            return;
        };
        let mut scan = match task {
            Task::Merge(mut merge) => {
                if self.editor.is_some() || self.detail_page.is_some() {
                    self.ordering = Some(Task::Merge(merge));
                    return;
                }
                let started = Instant::now();
                if !self.place_page(set, &mut merge, Some(started)) {
                    self.ordering = Some(Task::Merge(merge));
                } else if self.ordering.is_none() && merge.through < set.rows.len() {
                    self.merge_page(set, merge.through);
                }
                if self.ordering.is_some() {
                    ctx.request_repaint();
                }
                return;
            }
            Task::Sort(pending) => {
                match pending.reply.try_recv() {
                    Ok((rows, numeric, through)) => {
                        self.order = RowOrder::Indexed(rows);
                        self.numeric_sort = numeric;
                        if through < set.rows.len() {
                            self.merge_page(set, through);
                            if self.ordering.is_some() {
                                ctx.request_repaint();
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => self.ordering = Some(Task::Sort(pending)),
                    Err(mpsc::TryRecvError::Disconnected) => self.sort_failed(ctx, set),
                }
                return;
            }
            Task::Scan(scan) => scan,
        };
        let now = Instant::now();
        if scan.ready > now {
            ctx.request_repaint_after(scan.ready - now);
            self.ordering = Some(Task::Scan(scan));
            return;
        }
        while scan.next < set.rows.len() {
            let row = &set.rows[scan.next];
            let matched = scan.filter.matches(row, &self.exact);
            if matched {
                scan.rows.push(scan.next);
            }
            if let Some((col, _)) = self.sorting {
                scan.keys
                    .push(if matched { row[col].as_deref() } else { None });
            }
            scan.next += 1;
            if scan.next.is_multiple_of(64) && now.elapsed() >= SCAN_SLICE {
                self.ordering = Some(Task::Scan(scan));
                ctx.request_repaint();
                return;
            }
        }
        let Some((col, direction)) = self.sorting else {
            if scan.append
                && let RowOrder::Indexed(rows) = &mut self.order
            {
                rows.extend(scan.rows);
            } else {
                self.order = RowOrder::Indexed(scan.rows);
            }
            return;
        };
        let Some(sender) = SORTER.as_ref() else {
            self.sort_failed(ctx, set);
            return;
        };
        let (reply, receiver) = mpsc::sync_channel(1);
        let alive = Arc::new(());
        let job = SortJob {
            alive: Arc::downgrade(&alive),
            ctx: ctx.clone(),
            keys: scan.keys,
            rows: scan.rows,
            direction,
            numeric: numeric_column(set, col),
            reply,
        };
        match sender.try_send(job) {
            Ok(()) => {
                self.ordering = Some(Task::Sort(PendingSort {
                    reply: receiver,
                    _alive: alive,
                }))
            }
            Err(mpsc::TrySendError::Full(job)) => {
                scan.keys = job.keys;
                scan.rows = job.rows;
                self.ordering = Some(Task::Scan(scan));
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => self.sort_failed(ctx, set),
        }
    }

    fn sort_failed(&mut self, ctx: &Context, set: &ResultSet) {
        self.sorting = None;
        self.reorder(set);
        self.failed(
            "Não foi possível iniciar a ordenação. A ordem original foi restaurada.".into(),
            false,
        );
        ctx.request_repaint();
    }

    /// Sort only the appended rows. Binary search the insertion points, then
    /// move contiguous runs backwards in-place. Existing rows win ties.
    pub(super) fn merge_page(&mut self, set: &ResultSet, start: usize) {
        let RowOrder::Indexed(rows) = &mut self.order else {
            self.reorder(set);
            return;
        };
        let incoming_rows = set.rows.len() - start;
        if self.view_dirty
            || incoming_rows > DIRECT_ROWS
            || (self.sorting.is_some() && incoming_rows > 1024 && rows.len() > DIRECT_ROWS)
            || ((!self.search.is_empty()
                || self.report.as_ref().is_some_and(|r| r.criterion.is_some()))
                && incoming_rows.saturating_mul(set.columns.len()) > DIRECT_CELLS)
        {
            if !self.view_dirty && self.sorting.is_none() {
                // A wide cursor page may itself need several frames. Previously
                // filtered rows are still valid and selection indices are stable.
                let filter = Filter::new(&self.search, self.report.as_deref());
                self.ordering = Some(Task::Scan(Scan::new(filter, Some(start))));
            } else {
                self.reorder(set);
            }
            return;
        }
        if self.sorting.is_none() {
            let mut filter = Filter::new(&self.search, self.report.as_deref());
            rows.extend(
                (start..set.rows.len()).filter(|&r| filter.matches(&set.rows[r], &self.exact)),
            );
            return;
        }
        let mut merge = PageMerge {
            from: start,
            through: set.rows.len(),
            incoming: None,
            positions: Vec::new(),
        };
        if rows.len() > DIRECT_ROWS && incoming_rows > 64 {
            self.ordering = Some(Task::Merge(merge));
        } else {
            self.place_page(set, &mut merge, None);
        }
    }

    /// Find insertion points in slices while continuing to show the previous
    /// order. Publish all indices together so the selection never sees a
    /// partially merged page.
    fn place_page(
        &mut self,
        set: &ResultSet,
        merge: &mut PageMerge,
        started: Option<Instant>,
    ) -> bool {
        if self.view_dirty {
            self.reorder(set);
            return true;
        }
        let Some((col, direction)) = self.sorting else {
            return true;
        };
        let RowOrder::Indexed(rows) = &mut self.order else {
            self.reorder(set);
            return true;
        };
        let value = |i: usize| set.rows[i][col].as_deref();
        if merge.incoming.is_none() {
            let mut filter = Filter::new(&self.search, self.report.as_deref());
            let mut incoming: Vec<_> = (merge.from..merge.through)
                .filter(|&r| filter.matches(&set.rows[r], &self.exact))
                .collect();
            if sort(&mut incoming, direction, self.numeric_sort, value) != self.numeric_sort {
                // A newly arrived invalid numeric value requires a global text sort.
                self.reorder(set);
                return true;
            }
            merge.incoming = Some(incoming);
        }
        let incoming = merge.incoming.as_ref().unwrap();
        let mut end = merge.positions.last().copied().unwrap_or(rows.len());
        for &row in incoming.iter().rev().skip(merge.positions.len()) {
            let key = value(row);
            let number = if self.numeric_sort {
                key.and_then(numeric::parse)
            } else {
                None
            };
            let at = rows[..end].partition_point(|&old| {
                let ordering = if self.numeric_sort {
                    let n = value(old).and_then(numeric::parse);
                    compare(n.as_ref(), number.as_ref(), direction)
                } else {
                    compare(value(old), key, direction)
                };
                !ordering.is_gt()
            });
            merge.positions.push(at);
            end = at;
            if merge.positions.len().is_multiple_of(32)
                && started.is_some_and(|started| started.elapsed() >= SCAN_SLICE)
            {
                return false;
            }
        }
        let mut end = rows.len();
        rows.resize(end + incoming.len(), 0);
        for (i, (&row, &at)) in incoming
            .iter()
            .zip(merge.positions.iter().rev())
            .enumerate()
            .rev()
        {
            rows.copy_within(at..end, at + i + 1);
            rows[at + i] = row;
            end = at;
        }
        if self.selection.anchored() {
            merge.positions.reverse();
            self.shift_selection(&merge.positions);
        }
        true
    }
}
