//! Read-only view of an immutable PostgreSQL result set.
use database::ResultSet;
use egui::{
    Align2, Color32, CursorIcon, Event, EventFilter, FontId, Frame, Key, Label, Modal, Painter,
    Rect, RichText, ScrollArea, Sense, StrokeKind, Ui, Vec2, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use theme::{Icon, Palette, icon_font};

const ROW: f32 = 30.0;
const HEADER: f32 = 33.0;
const GUTTER: f32 = 50.0;
const PAGE_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Ascending,
    Descending,
}

/// Keep one grid per result. Sorting changes only the display order, never the SQL.
#[derive(Default)]
pub struct DataGrid {
    widths: Vec<f32>,
    order: Vec<usize>,
    sorting: Option<(usize, Direction)>,
    selected: Option<(usize, usize)>,
    detail_page: Option<usize>,
}

impl DataGrid {
    pub fn show(&mut self, ui: &mut Ui, set: &ResultSet) {
        let p = Palette::new(ui.visuals().dark_mode);
        let new_set = self.widths.len() != set.columns.len() || self.order.len() != set.rows.len();
        if new_set {
            *self = Self {
                widths: (0..set.columns.len())
                    .map(|col| suggested_width(set, col))
                    .collect(),
                order: (0..set.rows.len()).collect(),
                ..Self::default()
            };
        }

        let mut scroll = ScrollArea::both()
            .id_salt("data-grid")
            .content_margin(0)
            .min_scrolled_height(0.0)
            .min_scrolled_width(0.0)
            .auto_shrink([false; 2]);
        if new_set {
            scroll = scroll.scroll_offset(Vec2::ZERO);
        }
        scroll.show_viewport(ui, |ui, viewport| {
            let width = GUTTER + self.widths.iter().sum::<f32>();
            let height = HEADER + ROW * self.order.len() as f32;
            ui.set_min_size(vec2(width, height));
            let area = ui.clip_rect();
            let header = area.with_max_y(area.top() + HEADER);
            ui.painter().rect_filled(area, 0, p.surface);
            ui.painter().rect_filled(header, 0, p.bg);
            ui.painter().text(
                header.left_center() + vec2(GUTTER / 2.0, 0.0),
                Align2::CENTER_CENTER,
                "#",
                FontId::proportional(13.0),
                p.muted,
            );

            let focus = ui.interact(
                area,
                ui.make_persistent_id("grid-focus"),
                Sense::focusable_noninteractive(),
            );
            if focus.has_focus() && self.detail_page.is_none() {
                self.keyboard(ui, focus.id, set);
            }

            // Only create widgets for cells inside the viewport. The header and
            // row numbers stay fixed while both axes share a single scroll area.
            let first = (viewport.top() / ROW).floor() as usize;
            let end = ((viewport.bottom() - HEADER) / ROW).ceil() as usize;
            let body = area.with_min_y(header.bottom());
            let content = area.with_min_x(area.left() + GUTTER);
            let mut x = ui.max_rect().left() + GUTTER;
            let mut visible = Vec::new();
            for col in 0..self.widths.len() {
                if x >= area.right() {
                    break;
                }
                let rect = Rect::from_min_size(pos2(x, area.top()), vec2(self.widths[col], HEADER));
                x = rect.right();
                if x > content.left() {
                    self.header(ui, set, col, rect, content, p);
                    visible.push((col, rect.x_range()));
                }
            }
            let painter = ui.painter_at(body);
            for row in first..end.min(self.order.len()) {
                let y = ui.max_rect().top() + HEADER + row as f32 * ROW;
                let row_rect = Rect::from_x_y_ranges(body.x_range(), y..=y + ROW);
                let selected_row = self.selected.is_some_and(|(r, _)| r == row);
                let gutter = row_rect.with_max_x(content.left());
                painter.rect_filled(gutter, 0, if selected_row { p.tint } else { p.subtle });
                painter.text(
                    gutter.center(),
                    Align2::CENTER_CENTER,
                    row + 1,
                    FontId::monospace(12.0),
                    if selected_row { p.accent } else { p.muted },
                );
                for &(col, range) in &visible {
                    let rect = Rect::from_x_y_ranges(range, row_rect.y_range());
                    let clipped = rect.intersect(body).intersect(content);
                    if !clipped.is_positive() {
                        continue;
                    }
                    let value = set.rows[self.order[row]][col].as_deref();
                    let cell = ui.interact(clipped, focus.id.with((row, col)), Sense::CLICK);
                    if cell.clicked() || cell.secondary_clicked() {
                        self.selected = Some((row, col));
                        focus.request_focus();
                    }
                    if cell.double_clicked() {
                        self.detail_page = Some(0);
                    }
                    cell.context_menu(|ui| {
                        if ui.button("Copiar valor").clicked() {
                            ui.ctx().copy_text(value.unwrap_or("NULL").to_owned());
                            ui.close();
                        }
                        if ui.button("Ver conteúdo").clicked() {
                            self.detail_page = Some(0);
                            ui.close();
                        }
                    });
                    let painter = ui.painter_at(clipped);
                    if self.selected == Some((row, col)) {
                        painter.rect_filled(rect, 0, p.tint);
                        painter.rect_stroke(
                            rect.shrink(0.5),
                            0,
                            (1.0, p.accent),
                            StrokeKind::Inside,
                        );
                    } else if cell.hovered() {
                        painter.rect_filled(rect, 0, p.hover);
                    }
                    if let Some(text) = value {
                        draw_text(&painter, rect, text, FontId::proportional(14.0), p.text);
                    } else {
                        let badge = Rect::from_center_size(
                            rect.left_center() + vec2(32.0, 0.0),
                            vec2(43.0, 18.0),
                        );
                        painter.rect_filled(badge, 4, p.hover);
                        painter.text(
                            badge.center(),
                            Align2::CENTER_CENTER,
                            "NULL",
                            FontId::monospace(11.0),
                            p.muted,
                        );
                    }
                }
                painter.hline(area.left()..=x.min(area.right()), y + ROW, (1.0, p.line));
            }
            let bottom = (ui.max_rect().top() + height)
                .min(area.bottom())
                .max(header.bottom());
            for (_, range) in visible {
                painter.vline(range.max, header.bottom()..=bottom, (1.0, p.line));
            }
            ui.painter()
                .vline(content.left(), area.top()..=bottom, (1.0, p.line));
            ui.painter()
                .hline(area.x_range(), header.bottom(), (1.0, p.line));
            if self.order.is_empty() {
                painter.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "Nenhuma linha retornada",
                    FontId::proportional(14.0),
                    p.muted,
                );
            }
        });
        self.detail(ui, set, p);
    }

    fn header(&mut self, ui: &Ui, set: &ResultSet, col: usize, rect: Rect, clip: Rect, p: Palette) {
        let id = ui.make_persistent_id(("grid-column", col));
        let title = ui
            .interact(
                rect.shrink2(vec2(4.0, 0.0)).intersect(clip),
                id,
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{}\nOrdenar as linhas carregadas",
                set.columns[col]
            ));
        if title.clicked() {
            self.sort(set, col);
        }
        let painter = ui.painter_at(clip);
        let sorted = self.sorting.filter(|&(column, _)| column == col);
        let color = if sorted.is_some() { p.accent } else { p.text };
        if sorted.is_some() || title.hovered() {
            let arrow = match sorted {
                Some((_, Direction::Ascending)) => Icon::ArrowUp,
                Some((_, Direction::Descending)) => Icon::ArrowDown,
                None => Icon::ArrowUpDown,
            };
            painter.rect_filled(rect, 0, if sorted.is_some() { p.tint } else { p.hover });
            painter.text(
                rect.right_center() - vec2(16.0, 0.0),
                Align2::CENTER_CENTER,
                char::from(arrow),
                icon_font(14.0),
                color,
            );
        }
        draw_text(
            &painter,
            rect.with_max_x(rect.right() - 18.0),
            &set.columns[col],
            theme::bold(14.0),
            color,
        );
        let grip = Rect::from_center_size(rect.right_center(), vec2(8.0, HEADER));
        let resize = ui
            .interact(
                grip.intersect(clip),
                id.with("resize"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        if resize.double_clicked() {
            self.widths[col] = suggested_width(set, col);
        } else if resize.dragged() {
            self.widths[col] = (self.widths[col] + resize.drag_delta().x).clamp(76.0, 1200.0);
        }
        let border = if resize.hovered() || resize.dragged() {
            (2.0, p.accent)
        } else {
            (1.0, p.line)
        };
        painter.vline(rect.right(), rect.y_range(), border);
    }

    fn sort(&mut self, set: &ResultSet, col: usize) {
        self.sorting = match self.sorting {
            Some((c, Direction::Ascending)) if c == col => Some((col, Direction::Descending)),
            Some((c, Direction::Descending)) if c == col => None,
            _ => Some((col, Direction::Ascending)),
        };
        self.selected = None;
        self.order = (0..set.rows.len()).collect();
        let Some((_, direction)) = self.sorting else {
            return;
        };
        // Values arrive as text. Compare integers exactly, including BIGINT keys.
        // Use one comparison rule for the entire column to preserve transitivity.
        let value = |row: usize| set.rows[row][col].as_deref();
        let integers = self
            .order
            .iter()
            .copied()
            .filter_map(value)
            .all(|v| v.parse::<i128>().is_ok());
        self.order.sort_by(|&a, &b| {
            let (a, b) = if direction == Direction::Ascending {
                (a, b)
            } else {
                (b, a)
            };
            match (value(a), value(b)) {
                (Some(a), Some(b)) if integers => {
                    a.parse::<i128>().ok().cmp(&b.parse::<i128>().ok())
                }
                (a, b) => b.is_some().cmp(&a.is_some()).then_with(|| a.cmp(&b)),
            }
        });
    }

    fn keyboard(&mut self, ui: &Ui, id: egui::Id, set: &ResultSet) {
        let Some((row, col)) = self.selected else {
            return;
        };
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let (r, c) = ui.input(|i| {
            let delta = |next, prev| i.key_pressed(next) as isize - i.key_pressed(prev) as isize;
            (
                row.saturating_add_signed(delta(Key::ArrowDown, Key::ArrowUp))
                    .min(self.order.len() - 1),
                col.saturating_add_signed(delta(Key::ArrowRight, Key::ArrowLeft))
                    .min(self.widths.len() - 1),
            )
        });
        if (r, c) != (row, col) {
            self.selected = Some((r, c));
            let start = ui.max_rect().min + vec2(self.widths[..c].iter().sum(), r as f32 * ROW);
            ui.scroll_to_rect(
                Rect::from_min_size(start, vec2(GUTTER + self.widths[c], HEADER + ROW)),
                None,
            );
        }
        if ui.input(|i| i.events.contains(&Event::Copy)) {
            ui.ctx().copy_text(
                set.rows[self.order[r]][c]
                    .as_deref()
                    .unwrap_or("NULL")
                    .to_owned(),
            );
        }
        if ui.input(|i| i.modifiers.is_none() && i.key_pressed(Key::Enter)) {
            self.detail_page = Some(0);
        }
    }

    fn detail(&mut self, ui: &Ui, set: &ResultSet, p: Palette) {
        let (Some((row, col)), Some(page)) = (self.selected, self.detail_page) else {
            return;
        };
        let value = set.rows[self.order[row]][col].as_deref().unwrap_or("NULL");
        let pages = value.len().div_ceil(PAGE_BYTES).max(1);
        let bounds = ui.ctx().content_rect().size();
        let modal = Modal::new(ui.make_persistent_id(("cell-detail", row, col)))
            .frame(
                Frame::new()
                    .inner_margin(18)
                    .corner_radius(9)
                    .fill(p.surface)
                    .stroke((1.0, p.line)),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(620.0_f32.min(bounds.x - 60.0));
                ui.add(Label::new(RichText::new(&set.columns[col]).strong().size(16.0)).truncate());
                ui.add_space(10.0);
                Frame::new()
                    .fill(p.subtle)
                    .stroke((1.0, p.line))
                    .corner_radius(5)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ScrollArea::vertical()
                            .max_height(bounds.y * 0.5)
                            .id_salt(page)
                            .show(ui, |ui| {
                                ui.set_min_size(vec2(ui.available_width(), 64.0));
                                ui.add(
                                    Label::new(RichText::new(page_text(value, page)).monospace())
                                        .wrap()
                                        .selectable(true),
                                );
                            });
                    });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copiar valor").clicked() {
                        ui.ctx().copy_text(value.to_owned());
                    }
                    if pages > 1 {
                        if ui
                            .add_enabled(page > 0, egui::Button::new("Anterior"))
                            .clicked()
                        {
                            self.detail_page = Some(page - 1);
                        }
                        ui.label(format!("{} / {}", page + 1, pages));
                        if ui
                            .add_enabled(page + 1 < pages, egui::Button::new("Próxima"))
                            .clicked()
                        {
                            self.detail_page = Some(page + 1);
                        }
                    }
                    if ui.button("Fechar").clicked() {
                        ui.close();
                    }
                });
            });
        if modal.should_close() {
            self.detail_page = None;
        }
    }
}

// Bound text shaping even for multi-megabyte JSON, without altering clipboard data.
fn page_text(value: &str, page: usize) -> &str {
    let start = value.floor_char_boundary(page * PAGE_BYTES);
    let end = value.floor_char_boundary((page + 1) * PAGE_BYTES);
    &value[start..end]
}

fn draw_text(painter: &Painter, rect: Rect, text: &str, font: FontId, color: Color32) {
    let preview = text[..text.floor_char_boundary(768)].replace(['\t', '\r', '\n'], " ");
    let mut job = LayoutJob::simple_singleline(preview, font, color);
    job.wrap = TextWrapping::truncate_at_width(rect.width() - 20.0);
    let galley = painter.layout_job(job);
    painter.galley(
        rect.left_center() + vec2(10.0, -galley.size().y / 2.0),
        galley,
        color,
    );
}

fn suggested_width(set: &ResultSet, col: usize) -> f32 {
    let heading = set.columns[col].chars().count() + 5;
    let length = set
        .rows
        .iter()
        .take(24)
        .filter_map(|r| r[col].as_deref())
        .map(|s| s.chars().take(40).count())
        .max()
        .unwrap_or_default();
    (24.0 + heading.max(length) as f32 * 7.4).clamp(106.0, 320.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Modifiers, OutputCommand, PointerButton, RawInput};

    #[test]
    fn sorts_locally_and_restores_sql_order_including_nulls() {
        let mut grid = DataGrid::default();
        let set = ResultSet {
            columns: vec!["id".into()],
            rows: [
                Some("10"),
                None,
                Some("2"),
                Some("-2"),
                Some("9007199254740993"),
                Some("9007199254740992"),
            ]
            .into_iter()
            .map(|value| vec![value.map(str::to_owned)])
            .collect(),
        };
        grid.sort(&set, 0);
        assert_eq!(grid.order, [3, 2, 0, 5, 4, 1]);
        grid.sort(&set, 0);
        assert_eq!(grid.order, [1, 4, 5, 0, 2, 3]);
        grid.sort(&set, 0);
        assert_eq!(grid.order, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn inspector_preserves_every_character_across_pages() {
        let value = "🌎ç!".repeat(PAGE_BYTES);
        let pages = value.len().div_ceil(PAGE_BYTES);
        assert_eq!(
            (0..pages).map(|p| page_text(&value, p)).collect::<String>(),
            value
        );
        assert_eq!(page_text("", 0), "");
    }

    fn frame(
        ctx: &Context,
        grid: &mut DataGrid,
        set: &ResultSet,
        events: Vec<Event>,
    ) -> Vec<OutputCommand> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 240.0))),
            events,
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| grid.show(ui, set));
        let commands = frame.platform_output.commands.clone();
        frame.drop_without_applying_deltas();
        commands
    }

    #[test]
    fn click_and_copy_use_original_value_and_arrow_navigation() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let multiline = "açúcar\nmel\tchá".repeat(100);
        let set = ResultSet {
            columns: vec!["valor".into()],
            rows: vec![vec![Some(multiline.clone())], vec![None]],
        };
        frame(&ctx, &mut grid, &set, vec![]);
        let pos = pos2(GUTTER + 22.0, HEADER + 10.0);
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut grid,
                &set,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(grid.selected, Some((0, 0)));
        let commands = frame(&ctx, &mut grid, &set, vec![Event::Copy]);
        assert!(commands.contains(&OutputCommand::CopyText(multiline)));
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![Event::Key {
                key: Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(grid.selected, Some((1, 0)));
        let commands = frame(&ctx, &mut grid, &set, vec![Event::Copy]);
        assert!(commands.contains(&OutputCommand::CopyText("NULL".into())));
    }

    #[test]
    fn virtualizes_both_axes_and_keeps_headers_visible_after_scrolling() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let mut set = ResultSet {
            columns: (0..24).map(|i| format!("col{i}")).collect(),
            rows: (0..1000)
                .map(|r| vec![Some(format!("valor{r}")); 24])
                .collect(),
        };
        let render = |grid: &mut DataGrid, set: &ResultSet| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 240.0))),
                ..Default::default()
            };
            let frame = ctx.run_ui(input, |ui| grid.show(ui, set));
            let labels = frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            frame.drop_without_applying_deltas();
            labels
        };
        let before = render(&mut grid, &set);
        assert!(before.iter().any(|s| s == "col0"));
        assert!(before.iter().any(|s| s == "valor0"));
        assert!(before.len() < 60);
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![
                Event::PointerMoved(pos2(100., 100.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-900., -900.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        for _ in 0..8 {
            render(&mut grid, &set);
        }
        let after = render(&mut grid, &set);
        assert!(after.iter().any(|s| s.starts_with("col")));
        assert!(after.iter().any(|s| s.starts_with("valor")));
        assert!(
            !after.iter().any(|s| s == "col0" || s == "valor0"),
            "{after:?}"
        );
        assert!(after.len() < 60);
        set.rows.clear();
        let empty = render(&mut grid, &set);
        assert!(empty.iter().any(|s| s == "col0"));
        assert!(empty.iter().any(|s| s == "Nenhuma linha retornada"));
    }
}
