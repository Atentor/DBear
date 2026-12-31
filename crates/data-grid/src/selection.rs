use super::*;

type Cell = (usize, usize);
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Axis {
    #[default]
    Cell,
    Row,
    Column,
}

#[derive(Default)]
pub(super) struct Selection {
    // A click or drag is rectangular. Build cell masks only when Ctrl adds
    // holes or combines independent ranges.
    mask: Vec<bool>,
    base: Vec<bool>,
    anchor: Option<Cell>,
    pub axis: Axis,
    remove: bool,
    pub rows: Vec<usize>,
    pub cols: Vec<usize>,
    pub count: usize,
}

impl Selection {
    pub(super) fn anchored(&self) -> bool {
        self.anchor.is_some()
    }
}

/// Report filters may move the current row. Keep a selection only if every
/// selected physical row remains visible. Re-map disjoint cell masks too.
pub(super) struct SavedSelection {
    selected: Cell,
    selection: Selection,
    physical: Vec<usize>,
}

impl DataGrid {
    pub(super) fn save_report_selection(&mut self) {
        let (Some(bar), Some(selected)) = (self.report.as_mut(), self.selected) else {
            return;
        };
        if self
            .selection
            .rows
            .last()
            .is_some_and(|&r| r >= self.order.len())
        {
            return;
        }
        let physical = self
            .selection
            .rows
            .iter()
            .map(|&r| self.order.row(r))
            .collect();
        bar.saved = Some(SavedSelection {
            selected,
            selection: std::mem::take(&mut self.selection),
            physical,
        });
        self.selected = None;
    }

    pub(super) fn restore_report_selection(&mut self) {
        if self.ordering.is_some() {
            return;
        }
        let Some(SavedSelection {
            selected,
            mut selection,
            physical,
        }) = self.report.as_mut().and_then(|r| r.saved.take())
        else {
            return;
        };
        let mut display = vec![usize::MAX; self.row_count];
        for (i, row) in self.order.iter().enumerate() {
            display[row] = i;
        }
        if physical
            .iter()
            .any(|&p| display.get(p).is_none_or(|&n| n == usize::MAX))
        {
            return;
        }
        let map = |(r, c): Cell| {
            selection
                .rows
                .binary_search(&r)
                .ok()
                .map(|j| (display[physical[j]], c))
        };
        let Some(selected) = map(selected) else {
            return;
        };
        selection.anchor = selection.anchor.and_then(map).or(Some(selected));
        let width = self.widths.len();
        for cells in [&mut selection.mask, &mut selection.base] {
            if !cells.is_empty() {
                let mut remapped = vec![false; self.order.len() * width];
                for (&old, &p) in selection.rows.iter().zip(&physical) {
                    let new = display[p];
                    remapped[new * width..(new + 1) * width]
                        .copy_from_slice(&cells[old * width..(old + 1) * width]);
                }
                *cells = remapped;
            }
        }
        for (r, p) in selection.rows.iter_mut().zip(physical) {
            *r = display[p];
        }
        selection.rows.sort_unstable();
        self.selection = selection;
        self.selected = Some(selected);
    }
}

impl DataGrid {
    pub(super) fn in_range(&self, r: usize, c: usize) -> bool {
        let s = &self.selection;
        if s.mask.is_empty() {
            return s.count != 0
                && (s.cols[0]..=s.cols[s.cols.len() - 1]).contains(&c)
                && s.rows.binary_search(&r).is_ok();
        }
        s.mask
            .get(r * self.widths.len() + c)
            .copied()
            .unwrap_or(false)
    }

    /// A cursor page may insert records between selected rows. Preserve
    /// exactly the old cells (including Ctrl holes), not the display range.
    pub(super) fn shift_selection(&mut self, insert_before: &[usize]) {
        if insert_before.is_empty() {
            return;
        }
        let s = &mut self.selection;
        let w = self.widths.len();
        for mask in [&mut s.mask, &mut s.base] {
            if !mask.is_empty() {
                let mut end = self.order.len() - insert_before.len();
                mask.resize(self.order.len() * w, false);
                for (i, &at) in insert_before.iter().enumerate().rev() {
                    mask.copy_within(at * w..end * w, (at + i + 1) * w);
                    mask[(at + i) * w..(at + i + 1) * w].fill(false);
                    end = at;
                }
            }
        }
        for r in s
            .rows
            .iter_mut()
            .chain(s.anchor.as_mut().map(|cell| &mut cell.0))
            .chain(self.selected.as_mut().map(|cell| &mut cell.0))
        {
            *r += insert_before.partition_point(|&at| at <= *r);
        }
    }
    pub(super) fn select(&mut self, cell: Cell, extend: bool) {
        self.pick(cell, Axis::Cell, extend, false);
    }
    pub(super) fn pick(&mut self, cell: Cell, axis: Axis, extend: bool, add: bool) {
        let (h, w) = (self.order.len(), self.widths.len());
        if h == 0 || w == 0 {
            return;
        }
        let s = &mut self.selection;
        let start = !extend || s.anchor.is_none();
        if start {
            s.anchor = Some(cell);
            if add {
                if s.mask.is_empty() {
                    s.base.clear();
                    s.base.resize(h * w, false);
                    if let [first, ..] = s.cols.as_slice() {
                        let end = s.cols[s.cols.len() - 1] + 1;
                        for &row in &s.rows {
                            s.base[row * w + *first..row * w + end].fill(true);
                        }
                    }
                } else {
                    s.base.clone_from(&s.mask);
                }
            } else if s.base.capacity() > 64 * 1024 {
                // Don't retain two large dense Ctrl-selection masks for the
                // lifetime of a tab once it returns to ordinary clicks.
                s.base = Vec::new();
                s.mask = Vec::new();
            } else {
                s.base.clear();
            }
        }
        // Shift can extend a selection into a batch appended since the click.
        if !s.base.is_empty() {
            s.base.resize(h * w, false);
        }
        if start {
            s.remove = add
                && match axis {
                    Axis::Cell => s.base[cell.0 * w + cell.1],
                    Axis::Row => s.base[cell.0 * w..(cell.0 + 1) * w].iter().all(|v| *v),
                    Axis::Column => (0..h).all(|r| s.base[r * w + cell.1]),
                };
        }
        s.axis = axis;
        let (a, b) = s.anchor.unwrap();
        let (r, c) = cell;
        let rows = if axis == Axis::Column {
            0..h
        } else {
            a.min(r)..a.max(r) + 1
        };
        let cols = if axis == Axis::Row {
            0..w
        } else {
            b.min(c)..b.max(c) + 1
        };
        s.rows.clear();
        s.cols.clear();
        if s.base.is_empty() {
            s.mask.clear();
            s.count = rows.len() * cols.len();
            s.rows.extend(rows);
            s.cols.extend(cols);
            self.selected = Some(cell);
            return;
        }
        s.mask.clone_from(&s.base);
        for y in rows {
            s.mask[y * w + cols.start..y * w + cols.end].fill(!s.remove);
        }
        s.count = 0;
        let mut included = vec![false; w];
        for (y, line) in s.mask.chunks_exact(w).enumerate() {
            if !line.contains(&true) {
                continue;
            }
            s.rows.push(y);
            for (x, &on) in line.iter().enumerate() {
                if on {
                    s.count += 1;
                    included[x] = true;
                }
            }
        }
        s.cols.extend((0..w).filter(|&x| included[x]));
        self.selected = if s.mask[r * w + c] {
            Some(cell)
        } else {
            s.mask.iter().position(|v| *v).map(|i| (i / w, i % w))
        };
    }
    pub(super) fn select_all(&mut self) {
        if !self.order.is_empty() && !self.widths.is_empty() {
            self.select((0, 0), false);
            self.select((self.order.len() - 1, self.widths.len() - 1), true);
        }
    }

    pub(super) fn gesture(
        &mut self,
        response: &egui::Response,
        cell: Cell,
        axis: Axis,
        focus: egui::Id,
        object_rows: bool,
    ) {
        if self.ordering.is_some() || !response.enabled() {
            return;
        }
        let start = response.drag_started_by(egui::PointerButton::Primary);
        if response.clicked() || start || response.secondary_clicked() {
            let m = response.ctx.input(|i| i.modifiers);
            let inside = response.secondary_clicked()
                && if object_rows {
                    self.selection.rows.binary_search(&cell.0).is_ok()
                } else {
                    match axis {
                        Axis::Cell => self.in_range(cell.0, cell.1),
                        Axis::Row => (0..self.widths.len()).all(|c| self.in_range(cell.0, c)),
                        Axis::Column => (0..self.order.len()).all(|r| self.in_range(r, cell.1)),
                    }
                };
            if !inside {
                self.pick(cell, axis, m.shift, m.command);
            } else if object_rows {
                self.selected = Some(cell);
            }
            response.ctx.memory_mut(|m| m.request_focus(focus));
        }
        if (start || response.dragged() || response.drag_stopped())
            && let Some(pos) = response.interact_pointer_pos()
        {
            let origin = response.rect.min;
            let mut r = cell.0;
            let mut c = cell.1;
            if axis != Axis::Column && !self.order.is_empty() {
                r = r
                    .saturating_add_signed(((pos.y - origin.y) / ROW).floor() as isize)
                    .min(self.order.len() - 1);
            }
            if axis != Axis::Row {
                let mut dx = pos.x - origin.x;
                while c > 0 && dx < 0. {
                    c -= 1;
                    dx += self.widths[c];
                }
                while c + 1 < self.widths.len() && dx >= self.widths[c] {
                    dx -= self.widths[c];
                    c += 1;
                }
            }
            self.pick((r, c), axis, true, false);
        }
    }

    pub(super) fn selection_text(&self, set: &ResultSet, headers: bool, sep: char) -> String {
        let s = &self.selection;
        if s.count == 1
            && !headers
            && let Some((r, c)) = self.cell()
        {
            return self
                .shared(c, set.rows[r][c].as_deref())
                .unwrap_or("NULL")
                .into();
        }
        let mut text = String::new();
        let newline = if sep == ',' { "\r\n" } else { "\n" };
        if headers {
            clipboard::write_row(
                &mut text,
                s.cols.iter().map(|&c| Some(set.columns[c].as_str())),
                sep,
            );
        }
        for (i, &r) in s.rows.iter().enumerate() {
            if headers || i > 0 {
                text.push_str(newline);
            }
            clipboard::write_row(
                &mut text,
                s.cols.iter().map(|&c| {
                    if self.in_range(r, c) {
                        self.shared(c, set.rows[self.order.row(r)][c].as_deref())
                    } else {
                        Some("")
                    }
                }),
                sep,
            );
        }
        if sep == ',' {
            text.push_str(newline);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_selections_never_allocate_a_mask_per_cell() {
        let mut grid = DataGrid {
            widths: vec![95.; 1000],
            order: RowOrder::Natural(10_000),
            ..Default::default()
        };
        grid.select((5000, 500), false);
        grid.select((7000, 999), true);
        assert!(grid.in_range(6000, 700));
        assert!(!grid.in_range(4999, 700));
        grid.select_all();
        assert_eq!(grid.selection.count, 10_000_000);
        assert_eq!(grid.selection.mask.capacity(), 0);
        assert_eq!(grid.selection.base.capacity(), 0);
    }

    #[test]
    fn ordinary_click_releases_large_disjoint_selection_buffers() {
        let mut grid = DataGrid {
            widths: vec![95.; 100],
            order: RowOrder::Natural(1000),
            ..Default::default()
        };
        grid.select((2, 2), false);
        grid.pick((999, 97), Axis::Cell, false, true);
        assert_eq!(grid.selection.count, 2);
        assert!(!grid.selection.mask.is_empty());
        grid.select((750, 60), false);
        assert_eq!(grid.selection.mask.capacity(), 0);
        assert_eq!(grid.selection.base.capacity(), 0);
        assert!(grid.in_range(750, 60));
    }
}
