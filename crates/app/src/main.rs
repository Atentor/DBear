#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup;
mod brand;
mod designer;
mod desktop;
mod diagram;
mod home;
mod model;
mod object;
mod provider;
mod session_monitor;
mod sessions;
mod workspace;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280., 820.])
            .with_min_inner_size([800., 550.])
            .with_maximized(true)
            .with_icon(brand::window_icon()),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "DBear",
        options,
        Box::new(|cc| {
            Ok(Box::new(model::App::new(
                &cc.egui_ctx,
                settings::Settings::load(),
            )))
        }),
    )
}
