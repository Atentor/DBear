#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;
mod home;
mod model;
mod workspace;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280., 820.])
            .with_min_inner_size([800., 550.])
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "RestGO DBAdmin",
        options,
        Box::new(|cc| {
            Ok(Box::new(model::App::new(
                &cc.egui_ctx,
                settings::Settings::load(),
            )))
        }),
    )
}

fn window_icon() -> egui::IconData {
    // Small, high-contrast database mark for the window and task switcher.
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64 {
        for x in 0..64 {
            let dx = (x as f32 - 31.5).abs();
            let dy = (y as f32 - 31.5).abs();
            let outer = (dx - 19.).max(0.).hypot((dy - 19.).max(0.)) > 12.5;
            let ellipse = |cy: f32| ((dx / 17.).powi(2) + ((y as f32 - cy) / 6.5).powi(2)).sqrt();
            let white = (0.82..1.18).contains(&ellipse(18.))
                || ((15.4..18.7).contains(&dx) && (18..=45).contains(&y))
                || [31., 45.]
                    .iter()
                    .any(|&cy| y as f32 >= cy && (0.80..1.20).contains(&ellipse(cy)));
            rgba.extend_from_slice(if outer {
                &[0, 0, 0, 0]
            } else if white {
                &[255; 4]
            } else {
                &[0, 124, 105, 255]
            });
        }
    }
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}
