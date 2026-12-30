use crate::weights;
use egui::{Context, FontData, FontDefinitions, FontFamily, FontId, Id, Ui};
use settings::{FontChoice, FontPreferences, FontStyle, FontWeight};
use std::sync::Arc;

pub(super) const SCRIPT_FONT: &str = "JetBrains Mono NL";
pub(super) const EDITOR_FONT: &str = "JetBrains Mono";
pub(super) const PROPORTIONAL_FONT: &str = "DBear proportional";
pub(super) const SEMIBOLD_FONT: &str = "DBear proportional semibold";

pub(super) fn named(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

fn family(choice: FontChoice) -> Option<FontFamily> {
    Some(match choice {
        FontChoice::Default => return None,
        FontChoice::Proportional => named(PROPORTIONAL_FONT),
        FontChoice::Monospace => FontFamily::Monospace,
        FontChoice::JetBrainsMono => named(EDITOR_FONT),
        FontChoice::JetBrainsMonoNl => named(SCRIPT_FONT),
    })
}

pub fn font_label(ctx: &Context, choice: FontChoice) -> &'static str {
    let has_font = |name| {
        ctx.data(|data| {
            data.get_temp::<Arc<FontDefinitions>>(Id::NULL)
                .is_some_and(|fonts| fonts.font_data.contains_key(name))
        })
    };
    match choice {
        FontChoice::Default => "Padrão",
        FontChoice::Proportional if has_font("segoeui.ttf") => "Segoe UI",
        FontChoice::Proportional => "Ubuntu Light",
        FontChoice::Monospace if has_font("consola.ttf") => "Consolas",
        FontChoice::Monospace => "Hack",
        FontChoice::JetBrainsMono => EDITOR_FONT,
        FontChoice::JetBrainsMonoNl => SCRIPT_FONT,
    }
}

fn preferences(ctx: &Context) -> FontPreferences {
    ctx.data(|data| data.get_temp(Id::NULL)).unwrap_or_default()
}

pub fn set_font_preferences(ctx: &Context, prefs: FontPreferences) {
    let previous = ctx.data(|data| data.get_temp::<FontPreferences>(Id::NULL));
    if previous == Some(prefs) {
        return;
    }
    if previous.map(|p| (p.general, p.general_style)) != Some((prefs.general, prefs.general_style))
        && let Some(catalog) = ctx.data(|data| data.get_temp::<Arc<FontDefinitions>>(Id::NULL))
    {
        let mut fonts = (*catalog).clone();
        for target in [FontFamily::Proportional, super::bold(13.).family] {
            let selected = FontArea::General.font(ctx, &prefs, FontId::new(13., target.clone()));
            let mut faces = catalog.families[&selected.family].clone();
            let scale = selected.size / 13.;
            if scale != 1. {
                for name in &mut faces {
                    let mut data = (*catalog.font_data[name]).clone();
                    data.tweak.scale *= scale;
                    let alias = format!("DBear interface {name}");
                    fonts
                        .font_data
                        .entry(alias.clone())
                        .or_insert_with(|| Arc::new(data));
                    *name = alias;
                }
            }
            fonts.families.insert(target, faces);
        }
        ctx.set_fonts(fonts);
    }
    ctx.data_mut(|data| data.insert_temp(Id::NULL, prefs));
    ctx.request_repaint();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontArea {
    General,
    Grid,
    Editor,
}

impl FontArea {
    pub fn options(self, prefs: &FontPreferences) -> (FontChoice, FontStyle) {
        match self {
            Self::General => (prefs.general, prefs.general_style),
            Self::Grid => (prefs.grid, prefs.grid_style),
            Self::Editor => (prefs.editor, prefs.editor_style),
        }
    }

    pub fn set(self, prefs: &mut FontPreferences, choice: FontChoice, style: FontStyle) {
        match self {
            Self::General => (prefs.general, prefs.general_style) = (choice, style),
            Self::Grid => (prefs.grid, prefs.grid_style) = (choice, style),
            Self::Editor => (prefs.editor, prefs.editor_style) = (choice, style),
        }
    }

    fn base(choice: FontChoice, default: FontFamily) -> FontFamily {
        // Always resolve against the original faces so the sample and independent
        // areas never inherit the size or weight installed on the global aliases.
        match choice {
            FontChoice::Default | FontChoice::Proportional
                if default == super::bold(13.).family =>
            {
                named(SEMIBOLD_FONT)
            }
            FontChoice::Default if default == FontFamily::Proportional => named(PROPORTIONAL_FONT),
            other => family(other).unwrap_or(default),
        }
    }

    fn primary(self, choice: FontChoice) -> FontFamily {
        let default = if self == Self::Editor {
            editor_font().family
        } else {
            FontFamily::Proportional
        };
        Self::base(choice, default)
    }

    pub fn supports(self, ctx: &Context, choice: FontChoice, weight: FontWeight) -> bool {
        weights::available(ctx, &self.primary(choice), weight)
    }

    pub fn font(self, ctx: &Context, prefs: &FontPreferences, default: FontId) -> FontId {
        let (choice, style) = self.options(prefs);
        let mut base = Self::base(choice, default.family);
        if style.weight != FontWeight::Default {
            let weighted = if weights::available(ctx, &base, style.weight) {
                Some(weights::family(&base, style.weight))
            } else if choice == FontChoice::Default && self.supports(ctx, choice, style.weight) {
                // For example, a grid row number uses Consolas, which has no Light
                // face. Use the area's primary face for the explicitly chosen weight.
                Some(weights::family(&self.primary(choice), style.weight))
            } else {
                None
            };
            if let Some(weighted) = weighted {
                base = if self == Self::Editor {
                    weights::editor_family(&weighted)
                } else {
                    weighted
                };
            }
        }
        let base_size = f32::from(FontStyle::BASE_SIZE);
        FontId::new(
            default.size * style.resolved_size(f32::from(FontStyle::DEFAULT_SIZE)) / base_size,
            base,
        )
    }
}

pub fn grid_font(ui: &Ui, default: FontId) -> FontId {
    let prefs = preferences(ui.ctx());
    FontArea::Grid.font(ui.ctx(), &prefs, default)
}

pub fn editor_font() -> FontId {
    FontId::new(13.0, named(EDITOR_FONT))
}

pub fn editor_font_family(ui: &Ui) -> FontFamily {
    editor_text_font(ui, 13.).family
}

pub fn editor_text_font(ui: &Ui, size: f32) -> FontId {
    script_font_for(ui, FontId::new(size, named(EDITOR_FONT)))
}

pub fn script_font() -> FontId {
    FontId::new(13.0, named(SCRIPT_FONT))
}

pub fn script_text_font(ui: &Ui) -> FontId {
    script_font_for(ui, script_font())
}

pub fn script_font_for(ui: &Ui, default: FontId) -> FontId {
    FontArea::Editor.font(ui.ctx(), &preferences(ui.ctx()), default)
}

pub(super) fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Lucide".into(),
        FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES).into(),
    );
    fonts
        .families
        .insert(super::icon_font(16.).family, vec!["Lucide".into()]);
    let bold = super::bold(16.).family;
    fonts.families.insert(
        bold.clone(),
        fonts.families[&FontFamily::Proportional].clone(),
    );
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("WINDIR") {
        let dir = std::path::PathBuf::from(path).join("Fonts");
        for (file, family) in [
            ("segoeui.ttf", FontFamily::Proportional),
            ("seguisb.ttf", bold.clone()),
            ("consola.ttf", FontFamily::Monospace),
        ] {
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                fonts
                    .font_data
                    .insert(file.into(), FontData::from_owned(bytes).into());
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, file.into());
            }
        }
    }
    fonts.families.insert(
        named(PROPORTIONAL_FONT),
        fonts.families[&FontFamily::Proportional].clone(),
    );
    fonts
        .families
        .insert(named(SEMIBOLD_FONT), fonts.families[&bold].clone());

    let mut scripts = fonts.families[&FontFamily::Monospace].clone();
    // WebRad Monaco uses JetBrains Mono Light with ligatures off. The Latin TTF
    // omits GSUB and uses NL for other scripts.
    for (name, bytes) in [
        (
            SCRIPT_FONT,
            &include_bytes!("../../../assets/fonts/JetBrainsMonoNL-Light.ttf")[..],
        ),
        (
            EDITOR_FONT,
            &include_bytes!("../../../assets/fonts/JetBrainsMono-Light-Latin.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(
            name.into(),
            FontData::from_static(bytes)
                // Pixel snapping thickens the Light strokes at editor sizes.
                .tweak(egui::epaint::text::FontTweak {
                    hinting: Some(false),
                    ..Default::default()
                })
                .into(),
        );
        scripts.insert(0, name.into());
        fonts.families.insert(named(name), scripts.clone());
    }
    weights::install(&mut fonts);
    ctx.data_mut(|data| {
        data.insert_temp(Id::NULL, Arc::new(fonts));
        data.remove::<FontPreferences>(Id::NULL);
    });
    set_font_preferences(ctx, FontPreferences::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_editor_weights_identify_the_renderer_ink() {
        let ctx = Context::default();
        super::super::install(&ctx);
        let catalog = ctx
            .data(|data| data.get_temp::<Arc<FontDefinitions>>(Id::NULL))
            .unwrap();
        let mut prefs = FontPreferences::default();
        for weight in [
            FontWeight::Default,
            FontWeight::Light,
            FontWeight::Regular,
            FontWeight::Semibold,
            FontWeight::Bold,
        ] {
            let style = FontStyle {
                weight,
                ..Default::default()
            };
            FontArea::Editor.set(&mut prefs, FontChoice::JetBrainsMonoNl, style);
            let editor = FontArea::Editor.font(&ctx, &prefs, editor_font());
            assert_eq!(
                weights::editor_ink_weight(&editor.family),
                (weight != FontWeight::Default).then_some(weight),
            );
            for area in [FontArea::General, FontArea::Grid] {
                area.set(&mut prefs, FontChoice::JetBrainsMonoNl, style);
                let ordinary = area.font(&ctx, &prefs, FontId::proportional(13.));
                assert_eq!(weights::editor_ink_weight(&ordinary.family), None);
                assert_eq!(
                    catalog.families[&editor.family],
                    catalog.families[&ordinary.family]
                );
            }
        }

        prefs.editor = FontChoice::Monospace;
        prefs.editor_style.weight = FontWeight::Light;
        assert!(!FontArea::Editor.supports(&ctx, prefs.editor, prefs.editor_style.weight));
        let editor = FontArea::Editor.font(&ctx, &prefs, editor_font());
        assert_eq!(weights::editor_ink_weight(&editor.family), None);
    }

    #[test]
    fn general_preview_matches_applied_metrics_without_resizing_the_grid() {
        let ctx = Context::default();
        super::super::install(&ctx);
        let prefs = FontPreferences {
            general: FontChoice::JetBrainsMonoNl,
            general_style: FontStyle {
                size: Some(24),
                weight: FontWeight::Bold,
            },
            ..Default::default()
        };
        let measure = || {
            let mut widths = [0.; 3];
            ctx.run_ui(Default::default(), |ui| {
                let base = FontId::proportional(13.);
                let preview = FontArea::General.font(&ctx, &prefs, base.clone());
                let grid = grid_font(ui, base.clone());
                widths = [preview, base, grid].map(|font| {
                    ui.painter()
                        .layout_no_wrap("Configuração".into(), font, egui::Color32::WHITE)
                        .size()
                        .x
                });
            })
            .drop_without_applying_deltas();
            widths
        };
        let before = measure();
        set_font_preferences(&ctx, prefs);
        let after = measure();
        assert!(after[1] > before[1] * 1.5);
        assert!((after[1] - after[0]).abs() <= 1.);
        assert_eq!(after[2], before[2]);
        set_font_preferences(&ctx, FontPreferences::default());
        assert_eq!(measure(), before);
    }
}
