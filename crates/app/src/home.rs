use crate::model::App;
use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, glyph, palette, text};

pub const SHORTCUTS: [(&str, &str); 9] = [
    ("Nova conexão", "Ctrl + Shift + N"),
    ("Nova consulta", "Ctrl + N"),
    ("Abrir arquivo SQL", "Ctrl + O"),
    ("Salvar arquivo", "Ctrl + S"),
    ("Executar comando ou seleção", "Ctrl + Enter"),
    ("Executar script completo", "Ctrl + Shift + Enter"),
    ("Cancelar consulta", "Ctrl + ."),
    ("Alternar abas", "Ctrl + Tab"),
    ("Fechar aba", "Ctrl + W"),
];

const SAMPLES: [(Icon, &str, &str, &str); 3] = [
    (
        Icon::Table2,
        "Listar tabelas",
        "Schemas e tabelas disponíveis",
        "SELECT table_schema, table_name\nFROM information_schema.tables\nWHERE table_type = 'BASE TABLE'\n  AND table_schema NOT IN ('pg_catalog', 'information_schema')\nORDER BY table_schema, table_name;",
    ),
    (
        Icon::ChartColumn,
        "Tamanho das tabelas",
        "Espaço usado por dados e índices",
        "SELECT schemaname AS schema, relname AS tabela,\n       pg_size_pretty(pg_total_relation_size(relid)) AS tamanho\nFROM pg_catalog.pg_stat_user_tables\nORDER BY pg_total_relation_size(relid) DESC;",
    ),
    (
        Icon::Activity,
        "Sessões do banco",
        "Conexões e atividade atual",
        "SELECT pid, usename, application_name, state, backend_start\nFROM pg_catalog.pg_stat_activity\nWHERE datname = current_database()\nORDER BY backend_start DESC;",
    ),
];

impl App {
    pub fn home(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let size = ui.available_size();
        let width = (size.x - 64.).clamp(380., 840.);
        let offset = ((size.x - width) / 2.).max(8.);
        let wide = width >= 690.;
        let min_h = if wide { 483. } else { 465. };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(((size.y - min_h) * 0.34).max(16.));
                let bounds = ui.available_rect_before_wrap().shrink2(vec2(offset, 0.));
                ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.;
                    let (hero, _) = ui.allocate_exact_size(vec2(width, 218.), Sense::hover());
                    let base = hero.left_top();
                    let dark = ui.visuals().dark_mode;
                    let tone = if dark {
                        Color32::from_rgb(20, 43, 46)
                    } else {
                        Color32::from_rgb(237, 249, 246)
                    };
                    ui.painter().rect_filled(hero, 16, tone);
                    let inset = if width < 500. { 19. } else { 32. };
                    let left = base + vec2(inset, 0.);
                    glyph(ui, left + vec2(8., 38.), Icon::Database, 16., p.accent);
                    text(
                        ui,
                        left + vec2(24., 38.),
                        "PostgreSQL 18",
                        bold(14.),
                        p.accent,
                    );
                    text(
                        ui,
                        left + vec2(0., 79.),
                        "RestGO DBAdmin",
                        bold(33.),
                        p.text,
                    );
                    text(
                        ui,
                        left + vec2(0., 119.),
                        "Explore tabelas e execute consultas SQL.",
                        FontId::proportional(16.),
                        p.muted,
                    );
                    let mut buttons = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                left + vec2(0., 154.),
                                vec2(width - 2. * inset, 34.),
                            ))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    buttons.spacing_mut().item_spacing.x = 10.;
                    if action(&mut buttons, Icon::Plug, "Conectar banco", Kind::Primary).clicked() {
                        self.login(None);
                    }
                    if action(
                        &mut buttons,
                        Icon::SquareTerminal,
                        "Nova consulta",
                        Kind::Outline,
                    )
                    .clicked()
                    {
                        self.new_tab(None, String::new(), self.selected);
                    }
                    if width >= 596. {
                        illustration(ui, hero);
                    }
                    ui.add_space(27.);
                    ui.horizontal_top(|ui| {
                        let left = if wide { width * 0.54 } else { width };
                        ui.vertical(|ui| {
                            ui.set_width(left);
                            let (r, _) = ui.allocate_exact_size(vec2(left, 36.), Sense::hover());
                            text(ui, r.left_center(), "Consultas rápidas", bold(18.), p.text);
                            ui.add_space(6.);
                            for (i, (icon, title, hint, sql)) in SAMPLES.iter().enumerate() {
                                let (r, response) =
                                    ui.allocate_exact_size(vec2(left, 62.), Sense::click());
                                if response.hovered() {
                                    ui.painter().rect_filled(r, 8, p.subtle);
                                }
                                let center = r.left_center() + vec2(21., 0.);
                                let colors = [
                                    p.accent,
                                    if dark {
                                        Color32::LIGHT_BLUE
                                    } else {
                                        Color32::from_rgb(52, 102, 181)
                                    },
                                    if dark {
                                        Color32::from_rgb(188, 160, 244)
                                    } else {
                                        Color32::from_rgb(118, 79, 178)
                                    },
                                ];
                                let color = colors[i];
                                ui.painter().rect_filled(
                                    Rect::from_center_size(center, Vec2::splat(36.)),
                                    9,
                                    color.gamma_multiply(0.10),
                                );
                                glyph(ui, center, *icon, 19., color);
                                text(ui, center + vec2(31., -10.), title, bold(15.), p.text);
                                text(
                                    ui,
                                    center + vec2(31., 10.),
                                    hint,
                                    FontId::proportional(13.),
                                    p.muted,
                                );
                                glyph(
                                    ui,
                                    r.right_center() - vec2(13., 0.),
                                    Icon::ArrowUpRight,
                                    15.,
                                    p.muted,
                                );
                                if response.on_hover_text("Abrir SQL em nova aba").clicked() {
                                    self.new_tab(
                                        Some(title.to_string()),
                                        sql.to_string(),
                                        self.selected,
                                    );
                                }
                            }
                        });
                        if wide {
                            ui.add_space(width * 0.06);
                            ui.vertical(|ui| {
                                let w = ui.available_width();
                                let (r, _) = ui.allocate_exact_size(vec2(w, 36.), Sense::hover());
                                text(ui, r.left_center(), "Atalhos", bold(18.), p.text);
                                ui.add_space(10.);
                                for (name, keys) in &SHORTCUTS[..4] {
                                    let (r, _) =
                                        ui.allocate_exact_size(vec2(w, 42.), Sense::hover());
                                    text(
                                        ui,
                                        r.left_center(),
                                        name,
                                        FontId::proportional(14.),
                                        p.muted,
                                    );
                                    let mut right = r.right_center();
                                    for key in keys.rsplit(" + ") {
                                        let size =
                                            vec2(if key.len() == 1 { 24. } else { 40. }, 24.);
                                        let keycap = Rect::from_center_size(
                                            right - vec2(size.x / 2., 0.),
                                            size,
                                        );
                                        ui.painter().rect_filled(keycap, 5, p.subtle);
                                        ui.painter().rect_stroke(
                                            keycap,
                                            5,
                                            Stroke::new(1., p.line),
                                            StrokeKind::Inside,
                                        );
                                        ui.painter().text(
                                            keycap.center(),
                                            Align2::CENTER_CENTER,
                                            key,
                                            bold(12.),
                                            p.muted,
                                        );
                                        right.x -= size.x + 4.;
                                    }
                                }
                            });
                        }
                    });
                });
            });
    }
}

// A small vector diagram, drawn at the current display scale.
fn illustration(ui: &Ui, hero: Rect) {
    use egui::epaint::EllipseShape;
    let p = palette(ui);
    let center = hero.right_center() - vec2(((hero.width() - 330.) * 0.42).min(176.), 0.);
    let painter = ui.painter_at(hero.shrink(8.));
    let green = p.accent;
    for i in -10..=10 {
        for j in -5..=5 {
            let point = center + vec2(i as f32 * 16., j as f32 * 16.);
            if point.x > hero.left() + 348. {
                painter.circle_filled(point, 1.1, green.gamma_multiply(0.17));
            }
        }
    }
    let radius = vec2(56., 19.);
    let link = green.gamma_multiply(0.55);
    for (delta, icon) in [
        (vec2(-99., 33.), Icon::Table2),
        (vec2(94., -35.), Icon::Terminal),
    ] {
        let end = center + delta;
        let corner = pos2(end.x, center.y);
        painter.line_segment([center, corner], Stroke::new(1.5, link));
        painter.line_segment([corner, end], Stroke::new(1.5, link));
        painter.circle_filled(corner, 3., green);
        let r = Rect::from_center_size(end, Vec2::splat(44.));
        painter.rect_filled(r, 11, p.surface);
        painter.rect_stroke(
            r,
            11,
            Stroke::new(1., green.gamma_multiply(0.32)),
            StrokeKind::Inside,
        );
        glyph(ui, end, icon, 23., green);
    }
    for (i, color) in [
        Color32::from_rgb(13, 83, 79),
        Color32::from_rgb(0, 123, 109),
        Color32::from_rgb(9, 152, 130),
    ]
    .iter()
    .enumerate()
    {
        let top = center + vec2(0., 15. - i as f32 * 30.);
        let bottom = top + vec2(0., 27.);
        painter.add(EllipseShape::filled(bottom, radius, *color));
        painter.rect_filled(
            Rect::from_min_max(top - vec2(56., 0.), bottom + vec2(56., 0.)),
            0,
            *color,
        );
        painter.add(EllipseShape::filled(
            top,
            radius,
            if i == 2 {
                Color32::from_rgb(70, 195, 164)
            } else {
                Color32::from_rgb(139, 221, 200)
            },
        ));
        painter.circle_filled(top + vec2(-39., 26.), 2.5, Color32::from_rgb(190, 250, 230));
        painter.line_segment(
            [top + vec2(8., 32.), top + vec2(25., 30.)],
            Stroke::new(2., Color32::from_white_alpha(125)),
        );
    }
}
