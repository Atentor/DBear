//! Initial preferences are edited together. Only finishing the last step
//! commits the draft and marks setup complete, even without a connection.
use super::{App, Dialog, font_dialog, shortcut_dialog};
use egui::{Align, Align2, Context, Layout, Rect, RichText, Sense, StrokeKind, Ui, vec2};
use theme::{FontArea, FontPreferences, Icon, Palette, bold};
use ui::{Kind, action, glyph, palette, text};

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Theme,
    Fonts,
    Keys,
    Editor,
    Connection,
}

const STEPS: [(Step, &str); 5] = [
    (Step::Theme, "Tema"),
    (Step::Fonts, "Fontes"),
    (Step::Keys, "Atalhos"),
    (Step::Editor, "Editor"),
    (Step::Connection, "Conexão"),
];

pub(crate) struct Setup {
    index: usize,
    dark: bool,
    fonts: FontPreferences,
    area: FontArea,
    keys: shortcut_dialog::Draft,
    auto_indent: bool,
    auto_pairs: bool,
    connect: bool,
}

impl App {
    pub(crate) fn start_setup_if_needed(&mut self) {
        // A failed settings read also yields an empty profile list.
        if self.settings_writer.is_some()
            && self.connections.is_empty()
            && !self.setup_completed
            && self.dialog.is_none()
        {
            self.open_setup();
        }
    }

    pub(crate) fn open_setup(&mut self) {
        self.dialog = Some(Dialog::Setup(Box::new(Setup {
            index: 0,
            dark: self.dark,
            fonts: self.fonts,
            area: FontArea::General,
            keys: shortcut_dialog::Draft::new(&self.ctx),
            auto_indent: self.auto_indent,
            auto_pairs: self.auto_pairs,
            connect: false,
        })));
    }

    pub(crate) fn setup_dialog(&mut self, ctx: &Context) {
        let Some(Dialog::Setup(setup)) = &mut self.dialog else {
            return;
        };
        // Preview the theme in the wizard, including its child popups. Keep
        // the rest of the workspace on the saved theme until completion.
        theme::apply(ctx, setup.dark);
        let modal = ui::dialog(ctx, egui::Id::unique("setup"), 820., |ui| {
            theme::color_profile(ui, None);
            ui.spacing_mut().item_spacing = vec2(10., 8.);
            ui.horizontal(|ui| {
                let (logo, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
                self.logo.paint(ui, logo.center(), 32.);
                ui.label(RichText::new("Assistente de configuração").font(bold(20.)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.colored_label(
                        palette(ui).muted,
                        format!("Etapa {} de {}", setup.index + 1, STEPS.len()),
                    );
                });
            });
            setup.ui(ui)
        });
        theme::apply(ctx, self.dark);
        if modal.inner {
            let Some(Dialog::Setup(setup)) = self.dialog.take() else {
                return;
            };
            self.dark = setup.dark;
            self.fonts = setup.fonts;
            self.auto_indent = setup.auto_indent;
            self.auto_pairs = setup.auto_pairs;
            self.setup_completed = true;
            theme::apply(ctx, self.dark);
            theme::set_font_preferences(ctx, self.fonts);
            shortcuts::install(ctx, setup.keys.into_keys());
            self.persist();
            if setup.connect {
                self.login(None);
            }
        } else if modal.should_close() && setup.shortcut_draft().is_none_or(|draft| draft.dismiss())
        {
            self.dialog = None;
        }
    }
}

impl Setup {
    pub(super) fn shortcut_draft(&mut self) -> Option<&mut shortcut_dialog::Draft> {
        (STEPS[self.index].0 == Step::Keys).then_some(&mut self.keys)
    }

    fn ui(&mut self, ui: &mut Ui) -> bool {
        let step = STEPS[self.index].0;
        let p = palette(ui);
        ui.columns(STEPS.len(), |cols| {
            for (i, (col, (_, label))) in cols.iter_mut().zip(STEPS).enumerate() {
                let (r, _) =
                    col.allocate_exact_size(vec2(col.available_width(), 34.), Sense::hover());
                let active = i == self.index;
                let color = if i <= self.index { p.accent } else { p.muted };
                col.painter()
                    .rect_filled(r, 6., if active { p.tint } else { p.subtle });
                let center = r.left_center() + vec2(20., 0.);
                if i < self.index {
                    glyph(col, center, Icon::Check, 16., color);
                } else {
                    col.painter()
                        .text(center, Align2::CENTER_CENTER, i + 1, bold(13.), color);
                }
                text(col, center + vec2(16., 0.), label, bold(13.), color);
            }
        });
        ui.add_space(4.);
        let height = (ui.ctx().content_rect().height() - 210.).clamp(300., 360.);
        let ready = ui.push_id(self.index, |ui| {
            ui.set_min_height(height);
            match step {
                Step::Keys => return self.keys.wizard_ui(ui, height),
                Step::Fonts => {
                    let header = ui.horizontal(|ui| {
                        heading(ui, Icon::Type, "Fontes da IDE");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if action(ui, Icon::RotateCcw, "Restaurar padrão", Kind::Plain)
                                .on_hover_text("Restaurar a fonte desta área").clicked() {
                                font_dialog::reset_area(&mut self.fonts, self.area);
                            }
                        });
                    });
                    font_dialog::font_controls(ui, &mut self.fonts, &mut self.area,
                        height - header.response.rect.height() - ui.spacing().item_spacing.y);
                }
                Step::Theme | Step::Editor | Step::Connection => {
                    egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        if step == Step::Theme {
                            heading(ui, Icon::Palette, "Escolha o tema da IDE");
                            ui.colored_label(p.muted, "Você pode mudar o tema depois pelo menu Exibir.");
                            ui.add_space(6.);
                            ui.columns(2, |cols| {
                                for (col, dark) in cols.iter_mut().zip([false, true]) {
                                    if theme_card(col, dark, self.dark == dark, height) {
                                        self.dark = dark;
                                    }
                                }
                            });
                        } else if step == Step::Editor {
                            heading(ui, Icon::Settings2, "Editor de scripts");
                            ui.colored_label(p.muted, "Você pode mudar estas opções depois em Preferências → Configurações.");
                            ui.add_space(6.);
                            super::preferences::editor_options(ui, &mut self.auto_indent, &mut self.auto_pairs);
                            ui.add_space(6.);
                            ui.colored_label(p.muted, "Após digitar LOOP e pressionar Enter");
                            let indent = if self.auto_indent { "    " } else { "" };
                            let preview = if self.auto_pairs {
                                format!("LOOP\n{indent}│\nEND LOOP;")
                            } else {
                                format!("LOOP\n{indent}│")
                            };
                            egui::Frame::new().fill(p.subtle).corner_radius(6).inner_margin(10).show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.label(sql_editor::highlight_with_font(database::Engine::Oracle, &preview, self.dark, theme::editor_font()));
                            });
                        } else {
                            heading(ui, Icon::Database, "Deseja se conectar a um banco de dados?");
                            ui.colored_label(p.muted, "Ao concluir, o DBear salva todas as preferências escolhidas.");
                            ui.add_space(6.);
                            for (yes, icon, title, hint) in [
                                (true, Icon::DatabasePlus, "Sim, configurar uma conexão", "Abrir o formulário de conexão com PostgreSQL, Oracle, MySQL ou SQL Server."),
                                (false, Icon::Clock, "Agora não", "Você pode criar uma conexão depois em Arquivo → Nova conexão."),
                            ] {
                                if connection_option(ui, icon, title, hint, self.connect == yes) {
                                    self.connect = yes;
                                }
                            }
                        }
                    });
                }
            }
            true
        }).inner;
        if !ready {
            return false;
        }
        ui.separator();
        let mut finish = false;
        ui.horizontal(|ui| {
            if action(ui, Icon::X, "Cancelar", Kind::Plain)
                .on_hover_text("Sair sem salvar as alterações")
                .clicked()
            {
                ui.close();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if step == Step::Connection {
                    finish = action(ui, Icon::Check, "Concluir", Kind::Primary).clicked();
                } else if action(ui, Icon::ArrowRight, "Avançar", Kind::Primary).clicked() {
                    self.index += 1;
                }
                if step != Step::Theme
                    && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked()
                {
                    self.index -= 1;
                }
            });
        });
        finish
    }
}

fn heading(ui: &mut Ui, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        ui.label(theme::icon(icon, 20., palette(ui).accent));
        ui.label(RichText::new(title).font(bold(18.)));
    });
}

fn choice(ui: &mut Ui, label: &str, selected: bool, height: f32) -> (Rect, bool) {
    let p = palette(ui);
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    let hover = response.hovered() || response.has_focus();
    let fill = if selected {
        p.tint
    } else if hover {
        p.hover
    } else {
        p.subtle
    };
    let stroke = if selected || hover { p.accent } else { p.line };
    ui.painter()
        .rect(r, 8., fill, (1., stroke), StrokeKind::Inside);
    let center = r.right_top() + vec2(-24., 24.);
    ui.painter()
        .circle_stroke(center, 8., (1.5, if selected { p.accent } else { p.muted }));
    if selected {
        ui.painter().circle_filled(center, 4.5, p.accent);
    }
    (
        r,
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked(),
    )
}

fn connection_option(ui: &mut Ui, icon: Icon, title: &str, hint: &str, selected: bool) -> bool {
    let p = palette(ui);
    let description = ui.painter().layout(
        hint.into(),
        egui::FontId::proportional(14.),
        p.muted,
        ui.available_width() - 96.,
    );
    let (r, clicked) = choice(ui, title, selected, 58. + description.size().y);
    let at = r.left_top() + vec2(50., 24.);
    glyph(
        ui,
        at - vec2(25., 0.),
        icon,
        20.,
        if selected { p.accent } else { p.muted },
    );
    text(ui, at, title, bold(15.), p.text);
    ui.painter()
        .galley(at + vec2(0., 15.), description, p.muted);
    clicked
}

fn theme_card(ui: &mut Ui, dark: bool, selected: bool, height: f32) -> bool {
    let p = palette(ui);
    let title = if dark { "Escuro" } else { "Claro" };
    let (r, clicked) = choice(ui, title, selected, (height - 84.).min(254.));
    glyph(
        ui,
        r.left_top() + vec2(25., 24.),
        if dark { Icon::Moon } else { Icon::Sun },
        19.,
        p.accent,
    );
    text(ui, r.left_top() + vec2(44., 24.), title, bold(15.), p.text);
    let sample = Palette::new(dark);
    let view = Rect::from_min_max(
        r.left_top() + vec2(12., 46.),
        r.right_bottom() - vec2(12., 12.),
    );
    let painter = ui.painter();
    painter.rect(
        view,
        5.,
        sample.surface,
        (1., sample.line),
        StrokeKind::Inside,
    );
    let bar = Rect::from_min_size(view.min + vec2(1., 1.), vec2(view.width() - 2., 32.));
    painter.rect_filled(bar, 4., sample.subtle);
    glyph(
        ui,
        bar.left_center() + vec2(17., 0.),
        Icon::CodeXml,
        15.,
        sample.accent,
    );
    text(
        ui,
        bar.left_center() + vec2(32., 0.),
        "Consulta 1",
        bold(12.),
        sample.text,
    );
    glyph(
        ui,
        bar.right_center() - vec2(18., 0.),
        Icon::Play,
        14.,
        sample.accent,
    );
    let sql = "SELECT nome, cidade\nFROM clientes\nWHERE ativo = true\nORDER BY nome;";
    let job = sql_editor::highlight_with_font(
        database::Engine::PostgreSql,
        sql,
        dark,
        theme::editor_font(),
    );
    let lines = painter.layout_job(job);
    let origin = bar.left_bottom() + vec2(14., 12.);
    for (i, row) in lines.rows.iter().enumerate() {
        text(
            ui,
            origin + vec2(0., row.rect().center().y),
            &(i + 1).to_string(),
            theme::editor_font(),
            sample.muted,
        );
    }
    painter.galley(origin + vec2(25., 0.), lines, sample.text);
    clicked
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
