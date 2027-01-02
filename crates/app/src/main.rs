#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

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
#[cfg(all(windows, target_arch = "x86_64"))]
mod oracle_client;
mod oracle_object_editor;
mod provider;
mod session_monitor;
mod sessions;
mod ui_diagnostics;
mod workspace;

fn main() -> native::Result {
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        target_os = "macos",
        target_os = "linux"
    ))]
    if let Some(code) = model::update::elevation::installer_exit_code() {
        std::process::exit(code);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--rollback")) {
        model::update::rollback();
        return Ok(());
    }
    let _trace = ui_diagnostics::Capture::start()?;
    let preferences = settings::Settings::load();
    let workspace = settings::WorkspaceFile::local().and_then(model::recovery::Workspace::open);
    let layout = workspace.as_ref().map(|w| w.layout()).unwrap_or_default();
    let viewport = egui::ViewportBuilder::default()
        .with_title("DBear")
        .with_decorations(false)
        .with_inner_size(layout.size)
        .with_min_inner_size([800., 550.])
        .with_maximized(layout.maximized)
        .with_icon(brand::window_icon());
    native::run(viewport, |ctx| {
        let mut app = model::App::new(ctx, preferences);
        app.resume_workspace(workspace);
        app.start_setup_if_needed();
        app
    })
}
