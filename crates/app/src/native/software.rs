//! Default single-window renderer on Windows x64, including TS/RDP sessions.
//! Create the winit window directly so no graphics device or GL context is opened.
mod gdi;
mod raster;

use super::{Desktop, PassivePointer, Pointer};
use crate::{model::App, ui_diagnostics};
use eframe::{App as _, UserEvent};
use egui::{Context, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::run_on_demand::EventLoopExtRunOnDemand,
    window::{Window, WindowId},
};

pub(crate) fn run(
    events: &mut EventLoop<UserEvent>,
    viewport: ViewportBuilder,
    create: impl FnOnce(&Context) -> App,
) -> eframe::Result {
    let ctx = Context::default();
    let proxy = events.create_proxy();
    ctx.set_request_repaint_callback(move |info| {
        if let Some(when) = Instant::now().checked_add(info.delay) {
            let _ = proxy.send_event(UserEvent::RequestRepaint {
                viewport_id: info.viewport_id,
                when,
                cumulative_pass_nr: info.current_cumulative_pass_nr,
            });
        }
    });
    let window = Cell::new(None);
    let hover = Rc::new(PassivePointer {
        immediate_tabs: true,
        ..Default::default()
    });
    let mut desktop = Desktop {
        inner: Driver {
            ctx,
            viewport: viewport.with_title("DBear").with_decorations(true),
            create: Some(create),
            window: &window,
            hover: hover.clone(),
            surface: None,
            repaint: None,
            result: Ok(()),
        },
        window: &window,
        hover: &hover,
        pointer: Pointer::default(),
        release: None,
    };
    events.run_app_on_demand(&mut desktop)?;
    desktop.inner.result
}

struct Driver<'a, F> {
    ctx: Context,
    viewport: ViewportBuilder,
    create: Option<F>,
    window: &'a Cell<Option<WindowId>>,
    hover: Rc<PassivePointer>,
    surface: Option<Surface>,
    repaint: Option<Instant>,
    result: eframe::Result,
}

struct Surface {
    window: Window,
    input: egui_winit::State,
    app: App,
    raster: raster::Raster,
    first_frame: bool,
    refresh_all: bool,
}

impl<F> Driver<'_, F> {
    fn paint(&mut self, events: &ActiveEventLoop) {
        self.repaint = None;
        let Some(surface) = &mut self.surface else {
            return;
        };
        if let Err(error) = surface.draw(events, &self.ctx) {
            if surface.first_frame {
                self.result = Err(eframe::Error::AppCreation(error.into()));
                events.exit();
            } else {
                // Retry the entire image after a transient RDP disconnect.
                surface.refresh_all = true;
                self.repaint = Some(Instant::now() + Duration::from_millis(500));
            }
        }
    }
}

impl<F: FnOnce(&Context) -> App> ApplicationHandler<UserEvent> for Driver<'_, F> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let Some(create) = self.create.take() else {
            return;
        };
        if self.viewport.position.is_none()
            && let (Some(monitor), Some(size)) =
                (events.primary_monitor(), self.viewport.inner_size)
        {
            let screen = monitor.size().to_logical::<f32>(monitor.scale_factor());
            self.viewport.position = Some(egui::pos2(
                ((screen.width - size.x) * 0.5).max(0.),
                ((screen.height - size.y) * 0.5).max(0.),
            ));
        }
        let window = match egui_winit::create_window(&self.ctx, events, &self.viewport) {
            Ok(window) => window,
            Err(error) => {
                self.result = Err(error.into());
                events.exit();
                return;
            }
        };
        self.window.set(Some(window.id()));
        let input = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            events,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        let mut app = create(&self.ctx);
        app.native_frame = window.is_decorated();
        app.pointer = self.hover.clone();
        app.renderer_info = ui_diagnostics::renderer_ready(&window, None);
        window.request_redraw();
        self.surface = Some(Surface {
            window,
            input,
            app,
            raster: raster::Raster::default(),
            first_frame: true,
            refresh_all: true,
        });
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(surface) = &mut self.surface else {
            return;
        };
        if id != surface.window.id() {
            return;
        }
        match event {
            WindowEvent::Destroyed => events.exit(),
            WindowEvent::CloseRequested => {
                // Windows may suppress redraws while minimized. Allow DBear
                // to present its transaction and workspace prompts first.
                if surface.window.is_minimized() == Some(true) {
                    surface.window.set_minimized(false);
                }
                viewport_info(&mut surface.input)
                    .events
                    .push(ViewportEvent::Close);
                surface.window.request_redraw();
            }
            WindowEvent::RedrawRequested if surface.window.is_minimized() == Some(true) => {
                surface.refresh_all = true;
                self.repaint
                    .get_or_insert_with(|| Instant::now() + Duration::from_millis(100));
            }
            WindowEvent::RedrawRequested => {
                // Windows may expose a previously covered part of the window.
                // Always honor WM_PAINT, even if the egui meshes are unchanged.
                surface.refresh_all = true;
                self.paint(events);
            }
            _ => {
                if matches!(
                    event,
                    WindowEvent::Resized(_)
                        | WindowEvent::ScaleFactorChanged { .. }
                        | WindowEvent::Focused(true)
                        | WindowEvent::Occluded(_)
                ) {
                    surface.refresh_all = true;
                }
                if surface
                    .input
                    .on_window_event(&surface.window, &event)
                    .repaint
                {
                    // Coalesce input up to the end of this event batch. Only
                    // these app-initiated frames can safely skip unchanged rows.
                    self.repaint = Some(Instant::now());
                }
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: UserEvent) {
        let UserEvent::RequestRepaint {
            when,
            cumulative_pass_nr,
            ..
        } = event;
        // Ignore timers superseded by a more recent pass, as eframe does.
        if let Some(surface) = &self.surface
            && self
                .ctx
                .cumulative_pass_nr()
                .checked_sub(cumulative_pass_nr)
                .is_some_and(|age| age <= 1)
        {
            let when = if surface.window.is_minimized() == Some(true) {
                when.max(Instant::now() + Duration::from_millis(100))
            } else {
                when
            };
            self.repaint = Some(self.repaint.map_or(when, |old| old.min(when)));
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if self.repaint.is_some_and(|when| when <= Instant::now())
            && let Some(surface) = &mut self.surface
        {
            self.repaint = None;
            if surface.window.is_minimized() == Some(true) {
                surface.background(events, &self.ctx);
            } else {
                self.paint(events);
            }
        }
        events.set_control_flow(
            self.repaint
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        );
    }
}

fn viewport_info(input: &mut egui_winit::State) -> &mut egui::ViewportInfo {
    input
        .egui_input_mut()
        .viewports
        .entry(ViewportId::ROOT)
        .or_default()
}

impl Surface {
    // Keep polling database workers and autosave without painting or draining
    // keyboard and pointer input while Windows suppresses WM_PAINT.
    fn background(&mut self, events: &ActiveEventLoop, ctx: &Context) {
        let info = viewport_info(&mut self.input);
        egui_winit::update_viewport_info(info, ctx, &self.window, false);
        let output = ctx.run_logic(self.input.egui_input(), |ctx| self.app.run_logic(ctx));
        if self.app.exit {
            events.exit();
        } else if let Some(commands) = output.viewport_commands.get(&ViewportId::ROOT)
            && commands.contains(&ViewportCommand::Close)
        {
            viewport_info(&mut self.input)
                .events
                .push(ViewportEvent::Close);
            self.window.set_minimized(false);
            self.window.request_redraw();
        }
    }

    fn draw(&mut self, events: &ActiveEventLoop, ctx: &Context) -> std::io::Result<()> {
        let info = viewport_info(&mut self.input);
        egui_winit::update_viewport_info(info, ctx, &self.window, self.first_frame);
        let mut input = self.input.take_egui_input(&self.window);
        self.app.raw_input_hook(ctx, &mut input);
        let closing = input.viewport().close_requested();
        let mut output = ctx.run_ui(input, |ui| {
            self.app.run_logic(ui.ctx());
            self.app.draw_ui(ui);
        });
        self.app.output_hook(ctx, &mut output);
        let root = output.viewport_output.remove(&ViewportId::ROOT).unwrap();
        if closing && !root.commands.contains(&ViewportCommand::CancelClose) {
            events.exit();
            return Ok(());
        }
        self.input.handle_platform_output_with_event_loop(
            &self.window,
            events,
            output.platform_output,
        );
        let info = viewport_info(&mut self.input);
        egui_winit::process_viewport_commands(
            ctx,
            info,
            root.commands,
            &self.window,
            &mut Vec::new(),
        );
        if info.close_requested() {
            self.window.request_redraw();
        }

        let scale = output.pixels_per_point;
        let meshes = ctx.tessellate(output.shapes, scale);
        let size: [u32; 2] = self.window.inner_size().into();
        let size = size.map(|n| n as usize);
        let clear = ctx.global_style().visuals.panel_fill;
        let (pixels, rows) =
            self.raster
                .render_damage(size, scale, clear, &meshes, &output.textures_delta);
        let rows = if self.refresh_all { 0..size[1] } else { rows };
        if !rows.is_empty() {
            self.refresh_all = !gdi::present(&self.window, size, pixels, rows)?;
        }
        self.first_frame = false;
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.app.on_exit(None);
    }
}
