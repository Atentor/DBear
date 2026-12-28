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
    #[cfg(all(windows, target_arch = "x86_64"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--rollback")) {
        model::update::rollback();
        return Ok(());
    }
    let workspace = settings::WorkspaceFile::local().and_then(model::recovery::Workspace::open);
    let layout = workspace.as_ref().map(|w| w.layout()).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(layout.size)
            .with_min_inner_size([800., 550.])
            .with_maximized(layout.maximized)
            .with_icon(brand::window_icon()),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "DBear",
        options,
        Box::new(move |cc| {
            let mut app = model::App::new(&cc.egui_ctx, settings::Settings::load());
            app.resume_workspace(workspace);
            Ok(Box::new(app))
        }),
    )
}
