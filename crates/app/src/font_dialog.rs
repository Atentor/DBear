use super::{App, Dialog};
use egui::{Align, Button, ComboBox, FontId, Frame, Layout, Margin, RichText, Ui, vec2};
use theme::{FontArea, FontChoice, FontPreferences, FontStyle, FontWeight, Icon, bold};
use ui::{Kind, action, palette};

impl App {
    pub(crate) fn font_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Fonts(draft, area)) = &mut self.dialog else {
            return;
        };
        let modal = ui::dialog(ctx, egui::Id::unique("font-preferences"), 560., |ui| {
            theme::color_profile(ui, None);
            let p = palette(ui);
            ui.horizontal(|ui| {
                Frame::new()
                    .fill(p.tint)
                    .corner_radius(7)
                    .inner_margin(7)
                    .show(ui, |ui| {
                        ui.label(theme::icon(Icon::Type, 19., p.accent));
                    });
                ui.label(RichText::new("Fontes da IDE").font(bold(20.)));
            });
            egui::ScrollArea::vertical()
                .id_salt("font-settings-body")
                .max_height(ui::dialog_body_height(ctx))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    Frame::new()
                        .fill(p.subtle)
                        .stroke((1., p.line))
                        .corner_radius(7)
                        .inner_margin(3)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.;
                                let width = ui.available_width() - 6.;
                                for (section, label, icon, fraction) in [
                                    (FontArea::General, "Interface", Icon::PanelLeft, 0.31),
                                    (FontArea::Grid, "Grade", Icon::Table2, 0.25),
                                    (FontArea::Editor, "Editor de scripts", Icon::FileCode, 0.44),
                                ] {
                                    let active = *area == section;
                                    let button = Button::selectable(
                                        active,
                                        (
                                            theme::icon(
                                                icon,
                                                15.,
                                                if active { p.accent } else { p.muted },
                                            ),
                                            label,
                                        ),
                                    )
                                    .min_size(vec2((width * fraction).floor(), 31.));
                                    if ui.add(button).clicked() {
                                        *area = section;
                                    }
                                }
                            });
                        });
                    ui.add_space(3.);
                    controls(ui, *area, draft);
                    ui.add_space(3.);
                    ui.label(RichText::new("Prévia").font(bold(13.)).color(p.muted));
                    preview(ui, *area, draft);
                });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if action(ui, Icon::RotateCcw, "Restaurar padrão", Kind::Plain)
                    .on_hover_text("Restaurar a família, o tamanho e o peso desta área")
                    .clicked()
                {
                    area.set(draft, FontChoice::Default, FontStyle::default());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save = action(ui, Icon::Check, "Salvar", Kind::Primary).clicked();
                    if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                        ui.close();
                    }
                    save
                })
                .inner
            })
            .inner
        });
        if modal.inner {
            let fonts = *draft;
            self.dialog = None;
            if fonts != self.fonts {
                self.fonts = fonts;
                theme::set_font_preferences(ctx, fonts);
                self.persist();
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }
}

fn selector(ui: &mut Ui, label: &str, width: f32, text: &str, options: impl FnOnce(&mut Ui)) {
    let modal_layer = ui.layer_id();
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.;
        let label = ui.label(label);
        ComboBox::from_id_salt(label.id)
            .width(width)
            .truncate()
            .selected_text(text)
            .show_ui(ui, |ui| {
                theme::color_profile(ui, None);
                ui.ctx().set_sublayer(modal_layer, ui.layer_id());
                options(ui);
            })
            .response
            .on_hover_text(text)
            .labelled_by(label.id);
    });
}

fn controls(ui: &mut Ui, area: FontArea, draft: &mut FontPreferences) {
    let (mut choice, mut style) = area.options(draft);
    let available = ui.available_width() - ui.spacing().item_spacing.x * 2.;
    ui.horizontal_wrapped(|ui| {
        selector(
            ui,
            "Família",
            (available * 0.45).max(136.),
            theme::font_label(ui.ctx(), choice),
            |ui| {
                for option in [
                    FontChoice::Default,
                    FontChoice::Proportional,
                    FontChoice::Monospace,
                    FontChoice::JetBrainsMono,
                    FontChoice::JetBrainsMonoNl,
                ] {
                    ui.selectable_value(&mut choice, option, theme::font_label(ui.ctx(), option));
                }
            },
        );
        let current = style.size.unwrap_or(FontStyle::DEFAULT_SIZE);
        selector(
            ui,
            "Tamanho",
            (available * 0.21).max(76.),
            &format!("{current} px"),
            |ui| {
                for size in FontStyle::MIN_SIZE..=FontStyle::MAX_SIZE {
                    if ui
                        .selectable_label(current == size, format!("{size} px"))
                        .clicked()
                    {
                        style.size = (size != FontStyle::DEFAULT_SIZE).then_some(size);
                    }
                }
            },
        );
        // The original family can differ by platform. Offer its installed faces.
        if !area.supports(ui.ctx(), choice, style.weight) {
            style.weight = FontWeight::Default;
        }
        selector(
            ui,
            "Peso",
            (available * 0.34).max(105.),
            weight_label(style.weight),
            |ui| {
                for weight in [
                    FontWeight::Default,
                    FontWeight::Light,
                    FontWeight::Regular,
                    FontWeight::Semibold,
                    FontWeight::Bold,
                ] {
                    if area.supports(ui.ctx(), choice, weight) {
                        ui.selectable_value(&mut style.weight, weight, weight_label(weight));
                    }
                }
            },
        );
    });
    area.set(draft, choice, style);
}

fn weight_label(weight: FontWeight) -> &'static str {
    match weight {
        FontWeight::Default => "Automático",
        FontWeight::Light => "Leve",
        FontWeight::Regular => "Regular",
        FontWeight::Semibold => "Seminegrito",
        FontWeight::Bold => "Negrito",
    }
}

fn preview(ui: &mut Ui, area: FontArea, draft: &FontPreferences) {
    let p = palette(ui);
    let ctx = ui.ctx().clone();
    let font = |default| area.font(&ctx, draft, default);
    Frame::new()
        .fill(p.bg)
        .stroke((1., p.line))
        .corner_radius(7)
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(90.);
            ui.spacing_mut().item_spacing.y = 3.;
            match area {
                FontArea::General => {
                    ui.label(RichText::new("Explorador").font(font(bold(14.))));
                    ui.horizontal(|ui| {
                        ui.label(theme::icon(Icon::Database, 15., p.accent));
                        ui.label(RichText::new("Banco de vendas").font(font(bold(13.))));
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(18.);
                        ui.label(theme::icon(Icon::Table2, 14., p.muted));
                        ui.label(RichText::new("clientes").font(font(FontId::proportional(13.))));
                    });
                }
                FontArea::Grid => grid_sample(ui, draft),
                FontArea::Editor => {
                    let font = font(theme::editor_font());
                    let sql = "SELECT id, nome\nFROM clientes\nWHERE ativo = true;";
                    let job = sql_editor::highlight_with_font(
                        database::Engine::PostgreSql,
                        sql,
                        ui.visuals().dark_mode,
                        font,
                    );
                    ui.horizontal_top(|ui| {
                        let mut numbers = egui::text::LayoutJob::default();
                        let mut format = job.sections[0].format.clone();
                        format.color = p.muted;
                        numbers.append("1\n2\n3", 0., format);
                        let gutter = ui.label(numbers).rect;
                        ui.painter()
                            .vline(gutter.right() + 6., gutter.y_range(), (1., p.line));
                        ui.label(job);
                    });
                }
            }
        });
}

fn grid_sample(ui: &mut Ui, draft: &FontPreferences) {
    let p = palette(ui);
    let header = FontArea::Grid.font(ui.ctx(), draft, bold(13.));
    let body = FontArea::Grid.font(ui.ctx(), draft, FontId::proportional(13.));
    let row_height =
        ui.fonts_mut(|fonts| fonts.row_height(&body).max(fonts.row_height(&header))) + 7.;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), row_height * 3.),
        egui::Sense::hover(),
    );
    let columns = [0., 0.16, 0.67, 1.].map(|x| rect.left() + x * rect.width());
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect.with_max_y(rect.top() + row_height), 3., p.subtle);
    for x in &columns[1..3] {
        paint.vline(*x, rect.y_range(), (1., p.line));
    }
    for (row, values) in [
        ["id", "nome", "status"],
        ["1", "Ana Silva", "Ativo"],
        ["2", "Luís Costa", "Ativo"],
    ]
    .into_iter()
    .enumerate()
    {
        let y = rect.top() + row as f32 * row_height;
        if row > 0 {
            paint.hline(rect.x_range(), y, (1., p.line));
        }
        for (col, value) in values.into_iter().enumerate() {
            let cell =
                egui::Rect::from_x_y_ranges(columns[col]..=columns[col + 1], y..=y + row_height);
            paint.with_clip_rect(cell).text(
                cell.left_center() + vec2(8., 0.),
                egui::Align2::LEFT_CENTER,
                value,
                if row == 0 {
                    header.clone()
                } else {
                    body.clone()
                },
                if row == 0 { p.muted } else { p.text },
            );
        }
    }
}
