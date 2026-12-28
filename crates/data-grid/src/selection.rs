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
    mask: Vec<bool>,
    base: Vec<bool>,
    anchor: Option<Cell>,
    pub axis: Axis,
    remove: bool,
    pub rows: Vec<usize>,
    pub cols: Vec<usize>,
    pub count: usize,
}

impl DataGrid {
    pub(super) fn in_range(&self, r: usize, c: usize) -> bool {
        self.selection
            .mask
            .get(r * self.widths.len() + c)
            .copied()
            .unwrap_or(false)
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
                s.base.clone_from(&s.mask)
            } else {
                s.base.clear()
            }
        }
        // Shift can extend a selection into a batch appended since the click.
        s.base.resize(h * w, false);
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
        s.mask.clone_from(&s.base);
        for y in rows {
            s.mask[y * w + cols.start..y * w + cols.end].fill(!s.remove);
        }
        s.rows.clear();
        s.cols.clear();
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
    ) {
        let start = response.drag_started_by(egui::PointerButton::Primary);
        if response.clicked() || start || response.secondary_clicked() {
            let m = response.ctx.input(|i| i.modifiers);
            let inside = match axis {
                Axis::Cell => self.in_range(cell.0, cell.1),
                Axis::Row => (0..self.widths.len()).all(|c| self.in_range(cell.0, c)),
                Axis::Column => (0..self.order.len()).all(|r| self.in_range(r, cell.1)),
            };
            if !response.secondary_clicked() || !inside {
                self.pick(cell, axis, m.shift, m.command);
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
            return set.rows[r][c].as_deref().unwrap_or("NULL").into();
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
                        set.rows[self.order[r]][c].as_deref()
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
