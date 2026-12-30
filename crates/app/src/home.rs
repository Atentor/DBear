use crate::model::{App, ChooseAction, Tab};
use crate::provider::QuickQuery;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, glyph, palette, text};

pub const SHORTCUTS: [(&str, &str); 22] = [
    ("Nova conexão", "Ctrl + Shift + N"),
    ("Nova consulta", "Ctrl + N"),
    ("Abrir arquivo SQL", "Ctrl + O"),
    ("Salvar objeto, grade ou arquivo", "Ctrl + S"),
    ("Mostrar sugestões SQL", "Ctrl + Espaço"),
    ("Percorrer sugestões", "↑ ou ↓"),
    ("Aceitar sugestão", "Tab ou Enter"),
    ("Fechar sugestões", "Esc"),
    ("Executar comando ou seleção", "Ctrl + Enter"),
    ("Executar script completo", "Ctrl + Shift + Enter"),
    ("Cancelar consulta", "Ctrl + ."),
    ("Alternar abas", "Ctrl + Tab"),
    ("Fechar aba", "Ctrl + W"),
    ("Propriedades no Explorador", "F4"),
    ("Renomear objeto", "F2"),
    ("Excluir objeto", "Del"),
    ("Atualizar seção ou catálogo", "F5"),
    ("Depurar ou continuar na aba de depuração", "F5"),
    ("Alternar breakpoint", "F9"),
    ("Avançar sem entrar", "F10"),
    ("Entrar na chamada", "F11"),
    ("Parar depuração", "Shift + F5"),
];

const SHORTCUT_CARDS: [(Icon, Option<QuickQuery>, &str); 3] = [
    (
        Icon::Table2,
        Some(QuickQuery::Tables),
        "Tabelas acessíveis por esquema",
    ),
    (
        Icon::ChartColumn,
        Some(QuickQuery::Sizes),
        "Espaço usado pelas tabelas",
    ),
    (Icon::Activity, None, "Atividade e consultas do servidor"),
];

fn card_line(ui: &Ui, at: Pos2, right: f32, label: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(label.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - at.x).max(1.));
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(at - vec2(0., galley.size().y * 0.5), galley, color);
}

impl App {
    pub fn home(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let size = ui.available_size();
        let width = (size.x - 48.).clamp(360., 780.);
        let offset = ((size.x - width) / 2.).max(8.);
        let wide = width >= 690.;
        let body_height = ui::text_line_height(ui, FontId::proportional(13.));
        let small_heading_height = ui::text_line_height(ui, bold(14.));
        let heading_height = 28_f32.max(ui::text_line_height(ui, bold(16.)) + 6.);
        let button_height = ui::ACTION_HEIGHT.max(ui::text_line_height(ui, bold(13.)) + 6.);
        let min_h = 404.;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(((size.y - min_h) * 0.34).max(16.));
                let bounds = ui.available_rect_before_wrap().shrink2(vec2(offset, 0.));
                ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.;
                    let inset = if width < 500. { 16. } else { 24. };
                    let message = ui.painter().layout(
                        "Explore tabelas e execute consultas SQL.".into(),
                        FontId::proportional(14.),
                        p.muted,
                        width - 2. * inset,
                    );
                    let eyebrow_height = ui::text_line_height(ui, bold(13.));
                    let title_height = ui::text_line_height(ui, bold(28.));
                    let title_center = 58_f32.max(26. + (eyebrow_height + title_height) * 0.5 + 4.);
                    let message_center =
                        89_f32.max(title_center + (title_height + message.size().y) * 0.5 + 3.);
                    let buttons_top = 115_f32.max(message_center + message.size().y * 0.5 + 9.);
                    let hero_height = 166_f32.max(buttons_top + button_height + 20.);
                    let (hero, _) =
                        ui.allocate_exact_size(vec2(width, hero_height), Sense::hover());
                    let base = hero.left_top();
                    let dark = ui.visuals().dark_mode;
                    let tone = p.surface.lerp_to_gamma(p.tint, 0.60);
                    ui.painter().rect_filled(hero, 12, tone);
                    let left = base + vec2(inset, 0.);
                    glyph(ui, left + vec2(7., 26.), Icon::Database, 14., p.accent);
                    text(
                        ui,
                        left + vec2(20., 26.),
                        "PostgreSQL  ·  Oracle",
                        bold(13.),
                        p.accent,
                    );
                    text(
                        ui,
                        left + vec2(0., title_center),
                        "DBear",
                        bold(28.),
                        p.text,
                    );
                    let message_width = message.size().x;
                    ui.painter().galley(
                        left + vec2(0., message_center - message.size().y * 0.5),
                        message,
                        p.muted,
                    );
                    let mut buttons = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                left + vec2(0., buttons_top),
                                vec2(width - 2. * inset, button_height),
                            ))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    buttons.spacing_mut().item_spacing.x = 7.;
                    let connected = self
                        .connection(self.selected)
                        .is_some_and(|c| c.live.is_some());
                    let (icon, label) = if connected {
                        (Icon::RefreshCw, "Atualizar catálogo")
                    } else {
                        (Icon::Plug, "Conectar banco")
                    };
                    if action(&mut buttons, icon, label, Kind::Primary).clicked() {
                        if let Some(id) = self.selected {
                            self.use_profile(id, ChooseAction::Connect);
                            if connected {
                                self.refresh(id);
                            }
                        } else {
                            self.choose(ChooseAction::Connect);
                        }
                    }
                    if width >= 400. {
                        let size = (width - 328.).min(138.);
                        let center = hero.right_center() - vec2((width - 288.) * 0.45, 0.);
                        if left.x + message_width + 8. < center.x - size * 0.5 {
                            self.logo.paint(ui, center, size);
                        }
                    }
                    ui.add_space(18.);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        if ui::tool(ui, Icon::PanelLeft, "Alternar explorador  ·  Ctrl+B") {
                            self.sidebar = !self.sidebar;
                        }
                        if action(ui, Icon::SquarePlus, "Nova consulta", Kind::Plain).clicked() {
                            self.new_tab(None, String::new(), self.selected);
                        }
                        if action(ui, Icon::FolderOpen, "Abrir", Kind::Plain)
                            .on_hover_text("Abrir arquivo SQL")
                            .clicked()
                        {
                            self.open_file();
                        }
                        let mut target = None;
                        ui.add_enabled_ui(self.tabs.iter().any(Tab::can_save), |ui| {
                            ui.menu_button("Salvar", |ui| {
                                for tab in self.tabs.iter().filter(|t| t.can_save()) {
                                    if ui.button(tab.display_name()).clicked() {
                                        target = Some(tab.id);
                                        ui.close();
                                    }
                                }
                            });
                        });
                        if let Some(id) = target {
                            self.activate(Some(id));
                            self.save_active();
                        }
                    });
                    ui.add_space(12.);
                    ui.horizontal_top(|ui| {
                        let left = if wide { width * 0.54 } else { width };
                        ui.vertical(|ui| {
                            ui.set_width(left);
                            let (r, _) =
                                ui.allocate_exact_size(vec2(left, heading_height), Sense::hover());
                            text(ui, r.left_center(), "Acesso rápido", bold(16.), p.text);
                            ui.add_space(3.);
                            for (i, (icon, query, hint)) in SHORTCUT_CARDS.iter().enumerate() {
                                let title =
                                    query.map_or("Gerenciador de sessões", crate::provider::title);
                                let row_height =
                                    49_f32.max(small_heading_height + body_height + 10.);
                                let (r, response) =
                                    ui.allocate_exact_size(vec2(left, row_height), Sense::click());
                                if response.hovered() {
                                    ui.painter().rect_filled(r, 8, p.subtle);
                                }
                                let center = r.left_center() + vec2(17., 0.);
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
                                    Rect::from_center_size(center, Vec2::splat(30.)),
                                    7,
                                    color.gamma_multiply(0.10),
                                );
                                glyph(ui, center, *icon, 16., color);
                                let line_offset =
                                    9_f32.max((small_heading_height + body_height) * 0.25 + 1.);
                                card_line(
                                    ui,
                                    center + vec2(25., -line_offset),
                                    r.right() - 26.,
                                    title,
                                    bold(14.),
                                    p.text,
                                );
                                card_line(
                                    ui,
                                    center + vec2(25., line_offset),
                                    r.right() - 26.,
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
                                let tooltip = if query.is_some() {
                                    "Abrir SQL em nova aba"
                                } else {
                                    "Abrir gerenciador de sessões"
                                };
                                if response
                                    .on_hover_text(format!("{hint}\n{tooltip}"))
                                    .clicked()
                                {
                                    let action =
                                        query.map_or(ChooseAction::Sessions, ChooseAction::Quick);
                                    if let Some(id) = self.selected {
                                        self.use_profile(id, action);
                                    } else {
                                        self.choose(action);
                                    }
                                }
                            }
                        });
                        if wide {
                            ui.add_space(width * 0.06);
                            ui.vertical(|ui| {
                                let w = ui.available_width();
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(w, heading_height), Sense::hover());
                                text(ui, r.left_center(), "Atalhos", bold(16.), p.text);
                                ui.add_space(5.);
                                let key_font = bold(12.);
                                let key_height =
                                    21_f32.max(ui::text_line_height(ui, key_font.clone()) + 4.);
                                for (name, keys) in &SHORTCUTS[..4] {
                                    let row_height =
                                        35_f32.max(key_height + 6.).max(body_height + 6.);
                                    let (r, response) =
                                        ui.allocate_exact_size(vec2(w, row_height), Sense::hover());
                                    let mut right = r.right_center();
                                    for key in keys.rsplit(" + ") {
                                        let galley = ui.painter().layout_no_wrap(
                                            key.into(),
                                            key_font.clone(),
                                            p.muted,
                                        );
                                        let base_width: f32 =
                                            if key.len() == 1 { 22. } else { 36. };
                                        let size =
                                            vec2(base_width.max(galley.size().x + 8.), key_height);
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
                                        ui.painter().galley(
                                            Align2::CENTER_CENTER
                                                .anchor_size(keycap.center(), galley.size())
                                                .min,
                                            galley,
                                            p.muted,
                                        );
                                        right.x -= size.x + 4.;
                                    }
                                    card_line(
                                        ui,
                                        r.left_center(),
                                        right.x,
                                        name,
                                        FontId::proportional(13.),
                                        p.muted,
                                    );
                                    response.on_hover_text(format!("{name} · {keys}"));
                                }
                            });
                        }
                    });
                });
            });
    }
}
