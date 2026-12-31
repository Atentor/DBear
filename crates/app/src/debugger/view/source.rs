use super::*;
use egui::{Align2, Rect, Sense, Shape, UiBuilder, vec2};

impl Debugger {
    pub(super) fn source_view(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let gutter_font = theme::script_text_font(ui);
        let paused = self.paused.as_ref().map(|pause| pause.line);
        if std::mem::take(&mut self.reveal) {
            self.view.cursor = paused.map(|line| self.point(line));
            self.view.scroll = true;
        }
        let cursor = self.cursor_line();
        let editable = self.editable();
        let keys = shortcuts::bindings(ui.ctx());
        let (_, area) = ui.allocate_space(ui.available_size());
        let gutter_width = 38. + 39. * (gutter_font.size / theme::script_font().size).max(1.);
        let body = area.with_min_x((area.min.x + gutter_width).min(area.max.x));
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0, p.surface);
        painter.rect_filled(area.with_max_x(body.left()), 0, p.subtle);
        let line_bg = painter.add(Shape::Noop);
        let mut child = ui.new_child(UiBuilder::new().max_rect(body));
        child.shrink_clip_rect(body);
        let result = ScrollArea::both()
            .id_salt(("routine-source", self.source.oid))
            .auto_shrink([false; 2])
            .min_scrolled_height(0.)
            .min_scrolled_width(0.)
            .animated(false)
            .show_viewport(&mut child, |ui, viewport| {
                let galley = self
                    .view
                    .layout
                    .layout(ui, self.engine, &self.source.text, viewport);
                let response = Frame::NONE
                    .inner_margin(9)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(galley.clone()).selectable(true))
                    })
                    .inner;
                let origin = response.rect.min.to_vec2();
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let index = galley
                        .rows
                        .partition_point(|r| r.rect().bottom() + origin.y < pos.y);
                    let end = galley.rows.len() - usize::from(self.source.text.ends_with('\n'));
                    self.view.cursor = (index < end).then(|| self.point(index + 1));
                }
                if std::mem::take(&mut self.view.scroll)
                    && let Some(line) = cursor
                    && let Some(row) = galley.rows.get(line - 1)
                {
                    let rect = row.rect().translate(origin);
                    ui.scroll_to_rect(rect.with_max_x(rect.left() + 1.), Some(Align::Center));
                }
                (galley, origin)
            });
        let (galley, origin) = result.inner;
        let bottom = result.inner_rect.bottom();
        let gutter = area.with_max_x(body.left()).with_max_y(bottom);
        let first = galley
            .rows
            .partition_point(|r| r.rect().bottom() + origin.y < gutter.top());
        for (i, row) in galley.rows.iter().enumerate().skip(first) {
            let rect = row.rect().translate(origin);
            if rect.top() >= bottom
                || (i + 1 == galley.rows.len() && self.source.text.ends_with('\n'))
            {
                break;
            }
            let line = i + 1;
            let point = self.point(line);
            let row = Rect::from_x_y_ranges(gutter.x_range(), rect.y_range());
            let active = paused == Some(line);
            let marked = self.breakpoints.contains(&point);
            if active {
                let highlight = row
                    .with_max_x(result.inner_rect.right())
                    .intersect(area.with_max_y(bottom));
                painter.set(line_bg, Shape::rect_filled(highlight, 0, p.tint));
                painter.text(
                    row.left_center() + vec2(27., 0.),
                    Align2::CENTER_CENTER,
                    char::from(Icon::ArrowRight),
                    theme::icon_font(16.),
                    p.accent,
                );
            }
            let hit = ui.interact(
                row.intersect(gutter),
                ui.scope_id().with(("breakpoint", point.oid, line)),
                if editable {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if editable && hit.clicked() {
                self.view.cursor = Some(point);
                self.toggle_breakpoint(line);
            }
            let selected = cursor == Some(line);
            let ink = if active || selected {
                p.accent
            } else {
                p.muted
            };
            painter.text(
                row.right_center() - vec2(7., 0.),
                Align2::RIGHT_CENTER,
                line.to_string(),
                gutter_font.clone(),
                ink,
            );
            if marked || (editable && hit.hovered()) {
                let color = if marked {
                    p.danger
                } else {
                    p.danger.gamma_multiply(0.35)
                };
                painter.circle_filled(row.left_center() + vec2(10., 0.), 5., color);
            }
            if editable {
                let action = if marked { "Remover" } else { "Adicionar" };
                hit.on_hover_text(keys.tooltip(
                    Action::DebugBreakpoint,
                    &format!("{action} ponto de parada na linha {line}"),
                ));
            }
        }
        ui::rule(ui, body.left_top(), body.left_bottom());
    }

    pub(super) fn point(&self, line: usize) -> Breakpoint {
        Breakpoint {
            oid: self.source.oid,
            line,
        }
    }
}
