use super::{raster::Raster, tessellate};
use egui::{Align2, Color32, Context, FontId, Pos2, RawInput, Rect, pos2, vec2};
use theme::{FontArea, FontChoice, FontPreferences, FontStyle, FontWeight, Palette};

#[test]
fn sql_font_weights_change_raster_coverage_without_touching_interface_or_grid() {
    const SIZE: [usize; 2] = [500, 120];
    const EDITOR_START: usize = SIZE[0] * 72;
    const SAMPLE: &str = "SELECT total FROM pedidos WHERE id = 14";
    let input = || RawInput {
        screen_rect: Some(Rect::from_min_size(
            Pos2::ZERO,
            vec2(SIZE[0] as f32, SIZE[1] as f32),
        )),
        ..Default::default()
    };
    for dark in [false, true] {
        let ctx = Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, dark);
        let p = Palette::new(dark);
        let mut reference = Raster::default();
        let mut adjusted = Raster::default();
        let mut render = |prefs: FontPreferences| {
            let weight = prefs.editor_style.weight;
            theme::set_font_preferences(&ctx, prefs);
            let mut out = ctx.run_ui(input(), |ui| {
                ui.painter().text(
                    pos2(8., 8.),
                    Align2::LEFT_TOP,
                    SAMPLE,
                    FontId::proportional(13.),
                    p.text,
                );
                ui.painter().text(
                    pos2(8., 42.),
                    Align2::LEFT_TOP,
                    SAMPLE,
                    theme::grid_font(ui, FontId::proportional(13.)),
                    p.text,
                );
                let font = theme::editor_text_font(ui, 13.);
                assert_eq!(font.size, 14.);
                let job = sql_editor::highlight_with_font(
                    database::Engine::PostgreSql,
                    SAMPLE,
                    dark,
                    font,
                );
                let galley = ui.painter().layout_job(job);
                ui.painter().galley(pos2(8., 80.), galley, p.text);
            });
            let shapes = std::mem::take(&mut out.shapes);
            let scale = out.pixels_per_point;
            let plain = ctx.tessellate(shapes.clone(), scale);
            let styled = tessellate(&ctx, shapes, scale);
            let before = reference.render(SIZE, scale, p.bg, &plain, &out.textures_delta);
            let after = adjusted.render(SIZE, scale, p.bg, &styled, &out.textures_delta);
            assert!(
                before[..EDITOR_START] == after[..EDITOR_START],
                "interface or grid pixels changed for editor weight {weight:?}"
            );
            let before = &before[EDITOR_START..];
            let after = &after[EDITOR_START..];
            if matches!(weight, FontWeight::Default | FontWeight::Regular) {
                assert!(before == after, "identity weight {weight:?} changed pixels");
            }
            let result = (
                coverage(before, p.bg),
                coverage(after, p.bg),
                after.to_vec(),
            );
            out.drop_without_applying_deltas();
            result
        };

        for choice in [
            FontChoice::Default,
            FontChoice::Proportional,
            FontChoice::Monospace,
            FontChoice::JetBrainsMono,
            FontChoice::JetBrainsMonoNl,
        ] {
            let supports = |weight| FontArea::Editor.supports(&ctx, choice, weight);
            let style = FontStyle {
                size: Some(14),
                weight: if supports(FontWeight::Light) {
                    FontWeight::Light
                } else {
                    FontWeight::Default
                },
            };
            let general_family = if choice == FontChoice::Default {
                FontChoice::JetBrainsMono
            } else {
                choice
            };
            let prefs = FontPreferences {
                general: general_family,
                grid: general_family,
                editor: choice,
                general_style: style,
                grid_style: style,
                editor_style: style,
            };
            let (_, _, original) = render(prefs);
            let mut previous = None;
            for weight in [
                FontWeight::Default,
                FontWeight::Light,
                FontWeight::Regular,
                FontWeight::Semibold,
                FontWeight::Bold,
            ]
            .into_iter()
            .filter(|&weight| supports(weight))
            {
                let mut draft = prefs;
                draft.editor_style.weight = weight;
                let (before, after, _) = render(draft);
                match weight {
                    FontWeight::Default => continue,
                    FontWeight::Light => assert!(after < before),
                    FontWeight::Regular => {}
                    FontWeight::Semibold | FontWeight::Bold => assert!(after > before),
                }
                if let Some((previous_weight, previous_ink)) = previous {
                    assert!(
                        after > previous_ink,
                        "{choice:?} {weight:?} must render heavier than {previous_weight:?}"
                    );
                    if (previous_weight, weight) == (FontWeight::Light, FontWeight::Regular)
                        && matches!(
                            choice,
                            FontChoice::Default
                                | FontChoice::JetBrainsMono
                                | FontChoice::JetBrainsMonoNl
                        )
                    {
                        assert!(
                            100 * after >= 112 * previous_ink,
                            "{choice:?} Regular coverage {after} is too close to Light coverage {previous_ink}"
                        );
                    }
                }
                previous = Some((weight, after));
            }
            let (_, _, returned) = render(prefs);
            assert!(
                original == returned,
                "returning to {choice:?} {style:?} changed pixels"
            );
        }
    }
}

fn coverage(pixels: &[u32], bg: Color32) -> u32 {
    let [bg_r, bg_g, bg_b, _] = bg.to_array();
    pixels
        .iter()
        .map(|pixel| {
            let [_, r, g, b] = pixel.to_be_bytes();
            u32::from(r.abs_diff(bg_r)) + u32::from(g.abs_diff(bg_g)) + u32::from(b.abs_diff(bg_b))
        })
        .sum()
}
