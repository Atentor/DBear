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
    let preferences = settings::Settings::load();
    let legacy = preferences
        .as_ref()
        .map(|s| s.performance)
        .unwrap_or_default()
        .legacy();
    let primary = match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|a| a.to_str())
    {
        Some("--glow") => eframe::Renderer::Glow,
        Some("--wgpu") => eframe::Renderer::Wgpu,
        _ if legacy => eframe::Renderer::Glow,
        _ => eframe::Renderer::Wgpu,
    };
    let workspace = settings::WorkspaceFile::local().and_then(model::recovery::Workspace::open);
    let layout = workspace.as_ref().map(|w| w.layout()).unwrap_or_default();
    // eframe's run-and-return loop can be reused after a graphics setup error.
    // Once an App has been created, never reopen or replay its workspace.
    let startup = std::cell::RefCell::new(Some((preferences, workspace)));
    let run = |renderer| {
        let options = eframe::NativeOptions {
            renderer,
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
            Box::new(|cc| {
                let (preferences, workspace) =
                    startup.take().expect("one workspace per application");
                let mut app = model::App::new(&cc.egui_ctx, preferences);
                app.resume_workspace(workspace);
                Ok(Box::new(app))
            }),
        )
    };
    let result = run(primary);
    if result.is_err() && startup.borrow().is_some() {
        run(match primary {
            eframe::Renderer::Glow => eframe::Renderer::Wgpu,
            eframe::Renderer::Wgpu => eframe::Renderer::Glow,
        })
    } else {
        result
    }
}
