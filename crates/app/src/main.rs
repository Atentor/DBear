#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup;
mod brand;
mod designer;
mod desktop;
mod diagram;
mod home;
#[cfg(test)]
mod interaction_tests;
mod invalid_objects;
mod model;
mod native;
mod object;
mod oracle_object_editor;
mod provider;
mod session_monitor;
mod sessions;
mod ui_diagnostics;
mod workspace;

fn main() -> eframe::Result {
    #[cfg(all(windows, target_arch = "x86_64"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--rollback")) {
        model::update::rollback();
        return Ok(());
    }
    let _trace =
        ui_diagnostics::Capture::start().map_err(|err| eframe::Error::AppCreation(err.into()))?;
    let preferences = settings::Settings::load();
    let workspace = settings::WorkspaceFile::local().and_then(model::recovery::Workspace::open);
    let layout = workspace.as_ref().map(|w| w.layout()).unwrap_or_default();
    let mut events = winit::event_loop::EventLoop::with_user_event().build()?;
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size(layout.size)
            .with_min_inner_size([800., 550.])
            .with_maximized(layout.maximized)
            .with_icon(brand::window_icon()),
        centered: true,
        persist_window: false,
        dithering: false,
        ..Default::default()
    };
    let create = |ctx: &egui::Context| {
        let mut app = model::App::new(ctx, preferences);
        app.resume_workspace(workspace);
        app
    };
    #[cfg(all(windows, target_arch = "x86_64"))]
    if ui_diagnostics::requested_renderer().is_none()
        || std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--software"))
    {
        return native::software::run(&mut events, options.viewport, create);
    }
    native::run(&mut events, options, |cc| create(&cc.egui_ctx))
}
