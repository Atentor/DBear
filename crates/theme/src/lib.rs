use egui::{Color32, FontFamily, FontId, RichText};
pub use lucide_icons::Icon;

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
        .map(|n: u32| Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8));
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
        }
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

pub fn install(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions};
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
            s.spacing.scroll = egui::style::ScrollStyle::solid();
            s.spacing.scroll.bar_width = 8.;
            s.spacing.scroll.bar_inner_margin = 2.;
            s.spacing.scroll.foreground_color = true;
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
            v.hyperlink_color = p.accent;
            v.error_fg_color = p.danger;
            v.warn_fg_color = p.warning;
            v.interact_cursor = Some(egui::CursorIcon::PointingHand);
            v.selection.bg_fill = p.accent.gamma_multiply(0.25);
            v.selection.stroke = Stroke::new(1., p.accent);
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
