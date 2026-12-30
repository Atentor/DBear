use egui::{Color32, FontFamily, FontId, Rgba, RichText, Ui, Visuals};
pub use lucide_icons::Icon;

/// The first profile uses the built-in DBear palette instead of a generated color.
pub const DBEAR_PROFILE_ACCENT: u32 = u32::MAX;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub subtle: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub tint: Color32,
    pub hover: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub primary: Color32,
    pub primary_hover: Color32,
}

// Allocate contrasting hues first, pairing each with a shade for either background.
const PROFILE_COLORS: [[u32; 2]; 10] = [
    [0x255f9e, 0x83b7ff], // blue
    [0xa24923, 0xf8a783], // copper
    [0x6740a6, 0xc0a0fb], // violet
    [0x007664, 0x59d4bd], // teal
    [0x9a2f70, 0xf295ca], // raspberry
    [0x88621c, 0xe8c371], // ochre
    [0x106981, 0x6ecde4], // cyan
    [0x4a6d26, 0xb1cf7a], // moss
    [0xa23e51, 0xff9da4], // rose
    [0x4251a2, 0xa5adff], // indigo
];

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn luminance(color: Rgba) -> f32 {
    0.2126 * color.r() + 0.7152 * color.g() + 0.0722 * color.b()
}

fn darken_for_white(color: Color32) -> Color32 {
    let linear = Rgba::from(color);
    let scale = (0.15 / luminance(linear)).min(1.);
    Rgba::from_rgb(linear.r() * scale, linear.g() * scale, linear.b() * scale).into()
}

fn profile_color(index: u32, dark: bool) -> Color32 {
    if let Some(shades) = PROFILE_COLORS.get(index as usize) {
        return rgb(shades[usize::from(dark)]);
    }
    // Advance by the golden-angle fraction so later profiles still get distributed hues.
    let hue = (f64::from(index) * 0.381_966_011_25).fract() as f32;
    let saturation = [0.43, 0.52, 0.61][index as usize % 3];
    let color = Color32::from(egui::ecolor::HsvaGamma {
        h: hue,
        s: saturation,
        v: 0.90,
        a: 1.,
    });
    if dark { color } else { darken_for_white(color) }
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        let [
            bg,
            surface,
            subtle,
            line,
            text,
            muted,
            accent,
            tint,
            hover,
            danger,
            warning,
            primary,
        ] = if dark {
            [
                0x11151d, 0x171b24, 0x1c222e, 0x303948, 0xe3e9f2, 0x9aa9be, 0x45d2b3, 0x183b39,
                0x283140, 0xff8e88, 0xf7bd75, 0x087e6d,
            ]
        } else {
            [
                0xf4f6f9, 0xffffff, 0xf8fafc, 0xdfe5ed, 0x202d40, 0x607087, 0x007e6b, 0xddf5ef,
                0xeaf0f5, 0xb83242, 0x996013, 0x007c69,
            ]
        }
        .map(rgb);
        Self {
            bg,
            surface,
            subtle,
            line,
            text,
            muted,
            accent,
            tint,
            hover,
            danger,
            warning,
            primary,
            primary_hover: rgb(0x006759),
        }
    }

    pub fn for_profile(dark: bool, index: Option<u32>) -> Self {
        let palette = Self::new(dark);
        match index {
            None | Some(DBEAR_PROFILE_ACCENT) => palette,
            Some(index) => palette.with_accent(profile_color(index, dark), dark),
        }
    }

    pub fn for_ui(ui: &Ui) -> Self {
        Self::from_visuals(ui.visuals())
    }

    fn from_visuals(visuals: &Visuals) -> Self {
        let palette = Self::new(visuals.dark_mode);
        // DBear keeps these in sync when applying its accent to egui widgets.
        if visuals.hyperlink_color == visuals.selection.stroke.color {
            palette.with_accent(visuals.hyperlink_color, visuals.dark_mode)
        } else {
            palette
        }
    }

    fn with_accent(mut self, color: Color32, dark: bool) -> Self {
        if self.accent != color {
            self.accent = color;
            let tint = if dark { 0.16 } else { 0.10 };
            self.tint = self.surface.lerp_to_gamma(color, tint);
            self.primary = darken_for_white(color);
            self.primary_hover = self.primary.lerp_to_gamma(Color32::BLACK, 0.13);
        }
        self
    }

    fn apply_accent(self, visuals: &mut Visuals) {
        visuals.hyperlink_color = self.accent;
        visuals.selection.bg_fill = self.accent.gamma_multiply(0.25);
        visuals.selection.stroke.color = self.accent;
        for widget in [&mut visuals.widgets.active, &mut visuals.widgets.open] {
            widget.bg_fill = self.tint;
            widget.weak_bg_fill = self.tint;
            widget.bg_stroke.color = self.accent;
        }
    }
}

pub fn color_profile(ui: &mut Ui, index: Option<u32>) {
    let p = Palette::for_profile(ui.visuals().dark_mode, index);
    if ui.visuals().hyperlink_color != p.accent {
        p.apply_accent(ui.visuals_mut());
    }
}

// Egui areas and modal windows can be built directly from the context.
pub fn set_profile_accent(ctx: &egui::Context, index: Option<u32>) {
    let style = ctx.global_style();
    let p = Palette::for_profile(style.visuals.dark_mode, index);
    if style.visuals.hyperlink_color != p.accent {
        ctx.global_style_mut(|style| p.apply_accent(&mut style.visuals));
    }
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Lucide".into()))
}
pub fn icon(icon: Icon, size: f32, color: Color32) -> RichText {
    RichText::new(char::from(icon).to_string())
        .font(icon_font(size))
        .color(color)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Semibold".into()))
}

const SCRIPT_FONT: &str = "JetBrains Mono NL";
const EDITOR_FONT: &str = "JetBrains Mono";

pub fn editor_font() -> FontId {
    FontId::new(13.0, FontFamily::Name(EDITOR_FONT.into()))
}

pub fn script_font() -> FontId {
    FontId::new(13.0, FontFamily::Name(SCRIPT_FONT.into()))
}

struct BorderlessButtons;

impl egui::theme::StyleProvider<egui::widget_style::ButtonStyle> for BorderlessButtons {
    fn style(
        &mut self,
        args: &egui::widget_style::StyleArgs<'_>,
    ) -> egui::widget_style::ButtonStyle {
        let mut style: egui::widget_style::ButtonStyle = egui::theme::DefaultStyle.style(args);
        style.atom_layout.frame = style
            .atom_layout
            .frame
            .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::NONE, 0.);
        style
    }
}

pub fn install(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions};
    ctx.replace_widget_theme(BorderlessButtons);
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Lucide".into(),
        FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES).into(),
    );
    fonts
        .families
        .insert(icon_font(16.).family, vec!["Lucide".into()]);
    fonts.families.insert(
        bold(16.).family,
        fonts.families[&FontFamily::Proportional].clone(),
    );
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("WINDIR") {
        let dir = std::path::PathBuf::from(path).join("Fonts");
        for (file, family) in [
            ("segoeui.ttf", FontFamily::Proportional),
            ("seguisb.ttf", bold(16.).family),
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
    fonts.font_data.insert(
        SCRIPT_FONT.into(),
        FontData::from_static(include_bytes!(
            "../../../assets/fonts/JetBrainsMonoNL-Light.ttf"
        ))
        // Pixel snapping thickens the Light strokes at editor sizes.
        .tweak(egui::epaint::text::FontTweak {
            hinting: Some(false),
            ..Default::default()
        })
        .into(),
    );
    let mut scripts = fonts.families[&FontFamily::Monospace].clone();
    scripts.insert(0, SCRIPT_FONT.into());
    fonts.families.insert(script_font().family, scripts.clone());
    // WebRad Monaco: @fontsource/jetbrains-mono 5.3.1, Latin 300 normal.
    // The TTF omits GSUB to match fontLigatures: false. Keep NL for other scripts.
    fonts.font_data.insert(
        EDITOR_FONT.into(),
        FontData::from_static(include_bytes!(
            "../../../assets/fonts/JetBrainsMono-Light-Latin.ttf"
        ))
        .tweak(egui::epaint::text::FontTweak {
            hinting: Some(false),
            ..Default::default()
        })
        .into(),
    );
    scripts.insert(0, EDITOR_FONT.into());
    fonts.families.insert(editor_font().family, scripts);
    ctx.set_fonts(fonts);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let p = Palette::new(theme == egui::Theme::Dark);
        ctx.style_mut_of(theme, |s| {
            use egui::{Stroke, TextStyle, vec2};
            s.animation_time = 0.;
            s.scroll_animation = egui::style::ScrollAnimation::none();
            s.interaction.interact_radius = 0.;
            s.interaction.tooltip_grace_time = 0.;
            // Keep the tooltip delay, but let egui sleep until its deadline
            // instead of painting continuously to sample pointer velocity.
            s.interaction.show_tooltips_only_when_still = false;
            s.visuals.text_cursor.blink = false;
            s.visuals.text_cursor.preview = false;
            let dark = theme == egui::Theme::Dark;
            // Only interacting with the bar itself should change its appearance.
            let handle_opacity = if dark { 0.40 } else { 0.48 };
            s.spacing.scroll = egui::style::ScrollStyle {
                // Use opacity controls while reserving the same space as a solid bar.
                floating: true,
                bar_width: 8.,
                bar_inner_margin: 2.,
                floating_width: 8.,
                floating_allocated_width: 10.,
                foreground_color: true,
                dormant_background_opacity: 1.,
                active_background_opacity: 1.,
                interact_background_opacity: 1.,
                dormant_handle_opacity: handle_opacity,
                active_handle_opacity: handle_opacity,
                interact_handle_opacity: if dark { 0.60 } else { 0.64 },
                ..egui::style::ScrollStyle::solid()
            };
            s.spacing.scroll.fade.strength = 0.;
            s.spacing.scroll.kinetic.decay_time = 0.;
            s.spacing.scroll.kinetic.rubber_band = false;
            s.text_styles
                .insert(TextStyle::Body, FontId::proportional(13.));
            s.text_styles
                .insert(TextStyle::Button, FontId::proportional(13.));
            s.text_styles
                .insert(TextStyle::Monospace, FontId::monospace(15.));
            s.spacing.interact_size = vec2(24., 22.);
            s.spacing.item_spacing = vec2(5., 3.);
            s.spacing.button_padding = vec2(7., 3.);
            let v = &mut s.visuals;
            v.window_shadow = egui::epaint::Shadow::NONE;
            v.popup_shadow = egui::epaint::Shadow::NONE;
            v.window_fill = p.surface;
            v.window_stroke = Stroke::new(1., p.line);
            v.window_corner_radius = 10.into();
            v.panel_fill = p.surface;
            v.extreme_bg_color = p.surface;
            v.faint_bg_color = p.subtle;
            v.error_fg_color = p.danger;
            v.warn_fg_color = p.warning;
            v.interact_cursor = Some(egui::CursorIcon::PointingHand);
            v.selection.stroke.width = 1.;
            let w = &mut v.widgets;
            for (widget, fill, border) in [
                (&mut w.noninteractive, p.subtle, p.line),
                (&mut w.inactive, p.bg, p.line),
                (&mut w.hovered, p.hover, p.muted),
                (&mut w.active, p.tint, p.accent),
                (&mut w.open, p.tint, p.accent),
            ] {
                widget.fg_stroke = Stroke::new(1.3, p.text);
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1., border);
                widget.corner_radius = 6.into();
                widget.expansion = 0.;
            }
            p.apply_accent(v);
        });
    }
}

pub fn apply(ctx: &egui::Context, dark: bool) {
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let a = luminance(a.into());
        let b = luminance(b.into());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn horizontal_and_vertical_scrollbars_use_the_subdued_theme_color() {
        let ctx = egui::Context::default();
        install(&ctx);
        for dark in [false, true] {
            apply(&ctx, dark);
            let style = ctx.global_style();
            let scroll = style.spacing.scroll;
            assert_eq!(scroll.allocated_width(), 10.);
            assert_eq!(scroll.dormant_handle_opacity, scroll.active_handle_opacity);
            let handle = Palette::new(dark)
                .text
                .gamma_multiply(scroll.dormant_handle_opacity);
            let render = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(240., 180.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::ScrollArea::both().show(ui, |ui| {
                            ui.allocate_space(egui::vec2(600., 600.));
                        });
                    },
                )
            };
            render().drop_without_applying_deltas();
            let frame = render();
            let handles = frame
                .shapes
                .iter()
                .filter_map(|painted| match &painted.shape {
                    egui::Shape::Rect(rect) if rect.fill == handle => Some(rect.rect),
                    _ => None,
                });
            assert!(handles.clone().any(|rect| rect.height() == 8.));
            assert!(handles.clone().any(|rect| rect.width() == 8.));
            frame.drop_without_applying_deltas();
        }
    }

    #[test]
    fn profile_colors_are_distinct_and_legible_in_both_themes() {
        for dark in [false, true] {
            let standard = Palette::new(dark);
            let first = Palette::for_profile(dark, Some(DBEAR_PROFILE_ACCENT));
            assert_eq!(first.accent, standard.accent);
            assert_eq!(first.tint, standard.tint);
            assert_eq!(first.primary, standard.primary);
            let mut colors = std::collections::HashSet::from([first.accent]);
            for index in 0..64 {
                let p = Palette::for_profile(dark, Some(index));
                assert!(
                    colors.insert(p.accent),
                    "repeated color for profile {index}"
                );
                assert!(
                    contrast(p.accent, p.tint) >= 4.5,
                    "accent contrast for profile {index} (dark: {dark}): {}",
                    contrast(p.accent, p.tint)
                );
                assert!(contrast(p.primary, Color32::WHITE) >= 4.5);
                assert!(contrast(p.primary_hover, Color32::WHITE) >= 4.5);
            }
        }
    }
}
