use super::*;
use egui::{Align2, Color32, FontId, Key, Rect, Sense, pos2};
use std::borrow::Cow;

const COLUMNS: [&str; 7] = [
    "PID",
    "Usuário",
    "Banco de dados",
    "Aplicação",
    "Estado",
    "Início da consulta",
    "Consulta resumida",
];
fn columns(row: Option<&SessionActivity>, engine: database::Engine) -> [&'static str; 7] {
    let mut labels = COLUMNS;
    if row.is_some_and(|r| r.oracle.is_some()) {
        labels[0] = "SID";
        labels[2] = "Serviço";
    } else if engine == database::Engine::SqlServer {
        labels[0] = "SPID";
    } else if engine == database::Engine::MySql {
        labels[0] = "Conexão";
        labels[5] = "EVENT_ID";
    }
    labels
}

const HEADER: f32 = 27.;
const ROW: f32 = 24.;

pub(super) fn value(row: &SessionActivity, column: usize) -> Cow<'_, str> {
    let text = match column {
        0 => return Cow::Owned(row.pid.to_string()),
        1 => row.user.as_deref(),
        2 => row.database.as_deref(),
        3 => row.application.as_deref(),
        4 => row.state.as_deref(),
        5 => row
            .query_start
            .as_deref()
            .map(|s| s.split_once('|').map_or(s, |(date, _)| date)),
        _ if row.query.as_deref() == Some("<insufficient privilege>") => {
            Some("Privilégio insuficiente")
        }
        _ => row.query.as_deref(),
    };
    Cow::Borrowed(text.unwrap_or(""))
}

pub(super) fn copy_row(row: &SessionActivity, headers: bool, engine: database::Engine) -> String {
    let mut text = String::new();
    if headers {
        text.push_str(&columns(Some(row), engine).join("\t"));
        text.push('\n');
    }
    for i in 0..COLUMNS.len() {
        if i != 0 {
            text.push('\t');
        }
        text.push_str(&value(row, i).replace(['\r', '\n', '\t'], " "));
    }
    text
}

fn menu(ui: &mut Ui, row: &SessionActivity, show_idle: bool, ready: bool) -> Option<Intent> {
    let mut intent = None;
    let mut entry = |ui: &mut Ui, label: &str, enabled, choice| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            intent = Some(choice);
            ui.close();
        }
    };
    entry(ui, "Copiar linha", true, Intent::CopyRow(false));
    entry(ui, "Copiar com cabeçalho", true, Intent::CopyRow(true));
    entry(ui, "Copiar SQL", query(row).is_some(), Intent::CopySql);
    ui.separator();
    entry(
        ui,
        "Abrir SQL no editor",
        query(row).is_some(),
        Intent::OpenSql,
    );
    for action in [SessionAction::CancelQuery, SessionAction::Terminate] {
        entry(
            ui,
            control_label(action),
            ready && row.target(action).is_some(),
            Intent::Control(action),
        );
    }
    ui.separator();
    entry(
        ui,
        if show_idle {
            "Ocultar conexões ociosas"
        } else {
            "Mostrar conexões ociosas"
        },
        true,
        Intent::ToggleIdle,
    );
    entry(ui, "Atualizar sessões", ready, Intent::Refresh);
    intent
}

fn cell(ui: &Ui, rect: Rect, clip: Rect, label: &str, font: FontId, color: Color32) {
    let clipped = rect.intersect(clip);
    if !clipped.is_positive() {
        return;
    }
    let painter = ui.painter_at(clipped);
    let preview = label[..label.floor_char_boundary(512)].replace(['\r', '\n', '\t'], " ");
    let mut job = egui::text::LayoutJob::simple_singleline(preview, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 12.).max(1.));
    let galley = painter.layout_job(job);
    painter.galley(
        rect.left_center() + vec2(6., -galley.size().y * 0.5),
        galley,
        color,
    );
}

impl SessionsView {
    pub(super) fn grid(&mut self, ui: &mut Ui, ready: bool) -> Option<Intent> {
        let p = palette(ui);
        let header_font = theme::grid_font(ui, bold(12.));
        let body_font = theme::grid_font(ui, FontId::proportional(13.));
        let (header_height, row_height) = ui.fonts_mut(|fonts| {
            (
                (HEADER + header_font.size - 12.).max(fonts.row_height(&header_font) + 5.),
                (ROW + body_font.size - 13.).max(fonts.row_height(&body_font) + 3.),
            )
        });
        let mut intent = None;
        let width = ui.available_width() - ui.spacing().scroll.bar_width;
        let column_scale = (body_font.size / 13.).max(1.);
        let factor = (width / 990.).clamp(0.83, 1.2) * column_scale;
        let mut widths = [65., 100., 114., 145., 115., 176., 245.].map(|v| v * factor);
        widths[6] = (width - widths[..6].iter().sum::<f32>()).max(205. * column_scale);
        let table_width = widths.iter().sum::<f32>();
        ScrollArea::both()
            .id_salt("session-rows")
            .min_scrolled_width(0.)
            .min_scrolled_height(0.)
            .auto_shrink([false; 2])
            .content_margin(0)
            .show_viewport(ui, |ui, viewport| {
                let table_height = header_height + row_height * self.order.len() as f32;
                ui.set_min_size(vec2(table_width, table_height));
                let clip = ui.clip_rect();
                let origin = ui.max_rect().min;
                let header = clip.with_max_y((clip.top() + header_height).min(clip.bottom()));
                let body = clip.with_min_y(header.bottom());
                let focus = ui.interact(
                    clip,
                    ui.scope_id().with("sessions-focus"),
                    Sense::focusable_noninteractive(),
                );
                let mut x = origin.x;
                ui.painter().rect_filled(header, 0, p.subtle);
                for (index, (&label, width)) in columns(self.rows.first(), self.engine)
                    .iter()
                    .zip(widths)
                    .enumerate()
                {
                    let rect =
                        Rect::from_min_size(pos2(x, header.top()), vec2(width, header_height));
                    x += width;
                    let clipped = rect.intersect(header);
                    if !clipped.is_positive() {
                        continue;
                    }
                    let response = ui
                        .interact(clipped, focus.id.with(("column", index)), Sense::click())
                        .on_hover_text("Ordenar pela coluna");
                    if response.clicked() {
                        self.sort = Some((index, self.sort == Some((index, false))));
                        self.reorder();
                    }
                    let sort = self.sort.filter(|(col, _)| *col == index);
                    let color = if sort.is_some() { p.accent } else { p.muted };
                    let mut title = rect;
                    if let Some((_, descending)) = sort {
                        title.max.x -= 14.;
                        if clipped.contains(rect.right_center() - vec2(10., 0.)) {
                            ui::glyph(
                                ui,
                                rect.right_center() - vec2(10., 0.),
                                if descending {
                                    Icon::ArrowDown
                                } else {
                                    Icon::ArrowUp
                                },
                                12.,
                                color,
                            );
                        }
                    }
                    cell(ui, title, header, label, header_font.clone(), color);
                    ui.painter_at(header)
                        .vline(rect.right(), rect.y_range(), (1., p.line));
                }
                ui::hline(ui, header);
                if focus.has_focus() {
                    let arrow = ui.input(|i| {
                        [Key::ArrowDown, Key::ArrowUp]
                            .into_iter()
                            .find(|&k| i.key_pressed(k))
                    });
                    if let Some(key) = arrow {
                        let pos = self.order.iter().position(|i| Some(*i) == self.selected);
                        let next = pos.map_or(0, |n| {
                            if key == Key::ArrowDown {
                                (n + 1).min(self.order.len().saturating_sub(1))
                            } else {
                                n.saturating_sub(1)
                            }
                        });
                        self.selected = self.order.get(next).copied();
                        self.reveal = true;
                    }
                    if ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
                        intent = Some(Intent::CopyRow(false));
                    } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                        intent = Some(Intent::OpenSql);
                    }
                }
                if std::mem::take(&mut self.reveal)
                    && let Some(position) =
                        self.order.iter().position(|i| Some(*i) == self.selected)
                {
                    let y = origin.y + row_height * position as f32;
                    ui.scroll_to_rect(
                        Rect::from_x_y_ranges(clip.x_range(), y..=y + header_height + row_height),
                        None,
                    );
                }
                let first = (viewport.top() / row_height).floor() as usize;
                let end = ((viewport.bottom() - header_height) / row_height).ceil() as usize;
                for pos in first..end.min(self.order.len()) {
                    let index = self.order[pos];
                    let row = &self.rows[index];
                    let y = origin.y + header_height + row_height * pos as f32;
                    let rect = Rect::from_x_y_ranges(body.x_range(), y..=y + row_height);
                    let clipped = rect.intersect(body);
                    if !clipped.is_positive() {
                        continue;
                    }
                    let response =
                        ui.interact(clipped, focus.id.with(("pid", row.pid)), Sense::click());
                    if response.clicked() || response.secondary_clicked() {
                        self.selected = Some(index);
                        focus.request_focus();
                    }
                    if response.double_clicked() {
                        intent = Some(Intent::OpenSql);
                    }
                    response.context_menu(|ui| {
                        if let Some(choice) = menu(ui, row, self.show_idle, ready) {
                            self.selected = Some(index);
                            intent = Some(choice);
                        }
                    });
                    let painter = ui.painter_at(body);
                    if self.selected == Some(index) {
                        painter.rect_filled(rect, 0, p.tint);
                        painter.rect_filled(rect.with_max_x(rect.left() + 2.), 0, p.accent);
                    } else if response.hovered() {
                        painter.rect_filled(rect, 0, p.hover);
                    }
                    let mut x = origin.x;
                    for (i, width) in widths.into_iter().enumerate() {
                        let r = Rect::from_min_size(pos2(x, y), vec2(width, row_height));
                        x += width;
                        if !r.intersects(clipped) {
                            continue;
                        }
                        let value = value(row, i);
                        let color = match (i, value.as_ref()) {
                            (_, "") | (6, "Privilégio insuficiente") => p.muted,
                            (4, "active") => p.accent,
                            (4, s) if s.starts_with("idle in transaction") => p.warning,
                            _ => p.text,
                        };
                        cell(
                            ui,
                            r,
                            body,
                            if value.is_empty() { "—" } else { &value },
                            body_font.clone(),
                            color,
                        );
                    }
                    painter.hline(rect.x_range(), rect.bottom(), (1., p.line));
                }
                if self.order.is_empty() && body.is_positive() {
                    let empty = if !self.rows.is_empty() {
                        "Nenhuma sessão visível com o filtro atual"
                    } else {
                        "Nenhuma sessão para exibir"
                    };
                    ui.painter_at(body).text(
                        body.center(),
                        Align2::CENTER_CENTER,
                        empty,
                        body_font.clone(),
                        p.muted,
                    );
                }
            });
        intent
    }
}
