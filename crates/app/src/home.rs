use crate::model::{App, ChooseAction};
use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, glyph, palette, text};

pub const SHORTCUTS: [(&str, &str); 17] = [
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
];

const SHORTCUT_CARDS: [(Icon, &str, &str, Option<&str>); 3] = [
    (
        Icon::Table2,
        "Listar tabelas",
        "Schemas e tabelas disponíveis",
        Some(
            "SELECT table_schema, table_name\nFROM information_schema.tables\nWHERE table_type = 'BASE TABLE'\n  AND table_schema NOT IN ('pg_catalog', 'information_schema')\nORDER BY table_schema, table_name;",
        ),
    ),
    (
        Icon::ChartColumn,
        "Tamanho das tabelas",
        "Espaço usado por dados e índices",
        Some(
            "SELECT schemaname AS schema, relname AS tabela,\n       pg_size_pretty(pg_total_relation_size(relid)) AS tamanho\nFROM pg_catalog.pg_stat_user_tables\nORDER BY pg_total_relation_size(relid) DESC;",
        ),
    ),
    (
        Icon::Activity,
        "Gerenciador de sessões",
        "Atividade e consultas do servidor",
        None,
    ),
];

impl App {
    pub fn home(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let size = ui.available_size();
        let width = (size.x - 48.).clamp(360., 780.);
        let offset = ((size.x - width) / 2.).max(8.);
        let wide = width >= 690.;
        let min_h = 404.;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(((size.y - min_h) * 0.34).max(16.));
                let bounds = ui.available_rect_before_wrap().shrink2(vec2(offset, 0.));
                ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.;
                    let (hero, _) = ui.allocate_exact_size(vec2(width, 166.), Sense::hover());
                    let base = hero.left_top();
                    let dark = ui.visuals().dark_mode;
                    let tone = if dark {
                        Color32::from_rgb(20, 43, 46)
                    } else {
                        Color32::from_rgb(237, 249, 246)
                    };
                    ui.painter().rect_filled(hero, 12, tone);
                    let inset = if width < 500. { 16. } else { 24. };
                    let left = base + vec2(inset, 0.);
                    glyph(ui, left + vec2(7., 26.), Icon::Database, 14., p.accent);
                    text(
                        ui,
                        left + vec2(20., 26.),
                        "PostgreSQL 18",
                        bold(13.),
                        p.accent,
                    );
                    text(ui, left + vec2(0., 58.), "DBear", bold(28.), p.text);
                    text(
                        ui,
                        left + vec2(0., 89.),
                        "Explore tabelas e execute consultas SQL.",
                        FontId::proportional(14.),
                        p.muted,
                    );
                    let mut buttons = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                left + vec2(0., 115.),
                                vec2(width - 2. * inset, ui::ACTION_HEIGHT),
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
                        self.logo.paint(ui, center, size);
                    }
                    ui.add_space(18.);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        if ui::tool(ui, Icon::PanelLeft, "Alternar explorador  ·  Ctrl+B") {
                            self.sidebar = !self.sidebar;
                        }
                        if action(ui, Icon::SquarePlus, "Nova consulta", Kind::Outline).clicked() {
                            self.new_tab(None, String::new(), self.selected);
                        }
                        if action(ui, Icon::FolderOpen, "Abrir", Kind::Outline)
                            .on_hover_text("Abrir arquivo SQL")
                            .clicked()
                        {
                            self.open_file();
                        }
                        let can_save = |tab: &crate::model::Tab| {
                            tab.sql_tab()
                                || tab.grid.dirty()
                                || tab.design.as_ref().is_some_and(|f| f.shortcut_save())
                        };
                        let mut target = None;
                        ui.add_enabled_ui(self.tabs.iter().any(can_save), |ui| {
                            ui.menu_button("Salvar", |ui| {
                                for tab in self.tabs.iter().filter(|t| can_save(t)) {
                                    if ui.button(&tab.name).clicked() {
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
                            let (r, _) = ui.allocate_exact_size(vec2(left, 28.), Sense::hover());
                            text(ui, r.left_center(), "Acesso rápido", bold(16.), p.text);
                            ui.add_space(3.);
                            for (i, (icon, title, hint, sql)) in SHORTCUT_CARDS.iter().enumerate() {
                                let (r, response) =
                                    ui.allocate_exact_size(vec2(left, 49.), Sense::click());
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
                                text(ui, center + vec2(25., -9.), title, bold(14.), p.text);
                                text(
                                    ui,
                                    center + vec2(25., 9.),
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
                                let tooltip = if sql.is_some() {
                                    "Abrir SQL em nova aba"
                                } else {
                                    "Abrir gerenciador de sessões"
                                };
                                if response.on_hover_text(tooltip).clicked() {
                                    if let Some(sql) = sql {
                                        self.new_tab(
                                            Some(title.to_string()),
                                            sql.to_string(),
                                            self.selected,
                                        );
                                    } else {
                                        self.open_sessions(self.selected, None);
                                    }
                                }
                            }
                        });
                        if wide {
                            ui.add_space(width * 0.06);
                            ui.vertical(|ui| {
                                let w = ui.available_width();
                                let (r, _) = ui.allocate_exact_size(vec2(w, 28.), Sense::hover());
                                text(ui, r.left_center(), "Atalhos", bold(16.), p.text);
                                ui.add_space(5.);
                                for (name, keys) in &SHORTCUTS[..4] {
                                    let (r, _) =
                                        ui.allocate_exact_size(vec2(w, 35.), Sense::hover());
                                    text(
                                        ui,
                                        r.left_center(),
                                        name,
                                        FontId::proportional(13.),
                                        p.muted,
                                    );
                                    let mut right = r.right_center();
                                    for key in keys.rsplit(" + ") {
                                        let size =
                                            vec2(if key.len() == 1 { 22. } else { 36. }, 21.);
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
