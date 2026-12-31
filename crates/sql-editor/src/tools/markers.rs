use super::{Panel, SqlEditor};
use egui::{Rect, Shape, Stroke, StrokeKind, text::CharIndex, text_edit::TextEditOutput};
use theme::Palette;

impl SqlEditor {
    /// One hit target for the whole margin, including long scripts.
    pub(crate) fn bookmark_target(
        &mut self,
        ui: &egui::Ui,
        out: &TextEditOutput,
        margin: Rect,
    ) -> Option<usize> {
        let target = ui.interact(
            margin,
            self.id.with("bookmarks"),
            egui::Sense::click() - egui::Sense::FOCUSABLE,
        );
        let y = target.hover_pos()?.y - out.galley_pos.y;
        let rows = &out.galley.rows;
        let line = rows.partition_point(|row| row.rect().bottom() <= y);
        if y < rows.get(line)?.rect().top() {
            return None;
        }
        let keys = shortcuts::bindings(ui.ctx());
        let action = shortcuts::Action::ToggleBookmark;
        if target
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(keys.tooltip(action, action.label()))
            .clicked()
        {
            self.tools.toggle_bookmark(line);
            out.response.request_focus();
        }
        Some(line)
    }

    // These shapes sit behind the glyphs. Moving the caret never invalidates
    // syntax colors or lays out the script again.
    pub(crate) fn markers(
        &self,
        out: &TextEditOutput,
        start: usize,
        clip: Rect,
        p: Palette,
    ) -> Shape {
        let pair = (out.response.has_focus() && self.selection.is_empty())
            .then(|| self.brackets.adjacent(self.selection.primary.index.0))
            .flatten();
        let search = &self.tools.search;
        let hits = if matches!(self.tools.panel, Some(Panel::Find | Panel::Replace)) {
            search.hits.as_slice()
        } else {
            &[]
        };
        if hits.is_empty() && pair.is_none() {
            return Shape::Noop;
        }
        let rows = &out.galley.rows;
        if start >= rows.len() {
            return Shape::Noop;
        }
        let mut offset = self.highlighted.as_ref().unwrap().first_char(start);
        let mut shapes = Vec::new();
        for row in &rows[start..] {
            let bounds = row.rect().translate(out.galley_pos.to_vec2());
            if bounds.top() >= clip.bottom() {
                break;
            }
            let end = offset + row.char_count_excluding_newline().0;
            let span = |a: usize, b: usize| {
                let mut r = bounds;
                r.min.x += row.x_offset(CharIndex(a.saturating_sub(offset)));
                r.max.x = bounds.left() + row.x_offset(CharIndex(b.min(end) - offset));
                r.max.x = r.max.x.max(r.min.x + 2.);
                r.shrink2(egui::vec2(0., 1.))
            };
            let first = hits.partition_point(|h| h.chars.end < offset);
            for (i, hit) in hits.iter().enumerate().skip(first) {
                if hit.chars.start > end {
                    break;
                }
                if hit.chars.end == offset && !hit.chars.is_empty() {
                    continue;
                }
                let r = span(hit.chars.start, hit.chars.end);
                if r.intersects(clip) {
                    let active = Some(i) == search.current;
                    let color = if active { p.accent } else { p.warning };
                    shapes.push(Shape::rect_filled(
                        r,
                        2.,
                        color.gamma_multiply(if active { 0.28 } else { 0.17 }),
                    ));
                    if active {
                        shapes.push(Shape::rect_stroke(
                            r,
                            2.,
                            Stroke::new(1., color),
                            StrokeKind::Inside,
                        ));
                    }
                }
            }
            if let Some((at, mate)) = pair {
                let color = if mate.is_some() { p.accent } else { p.danger };
                for pos in [Some(at), mate].into_iter().flatten() {
                    if (offset..end).contains(&pos) {
                        let r = span(pos, pos + 1).expand(0.5);
                        shapes.push(Shape::rect_filled(r, 2., color.gamma_multiply(0.23)));
                        shapes.push(Shape::rect_stroke(
                            r,
                            2.,
                            Stroke::new(1., color),
                            StrokeKind::Inside,
                        ));
                    }
                }
            }
            offset += row.char_count_including_newline().0;
        }
        Shape::Vec(shapes)
    }
}
