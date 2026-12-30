//! Single-window GDI renderer for Windows, including TS/RDP sessions.
#[path = "software/gdi.rs"]
mod gdi;
#[path = "software/raster.rs"]
mod raster;

use super::{Application, Desktop, PassivePointer, Pointer, UserEvent};
use crate::ui_diagnostics;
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

pub(crate) fn run<A: Application>(
    events: &mut EventLoop<UserEvent>,
    viewport: ViewportBuilder,
    create: impl FnOnce(&Context) -> A,
) -> super::Result {
    let ctx = Context::default();
    let proxy = events.create_proxy();
    ctx.set_request_repaint_callback(move |info| {
        if let Some(when) = Instant::now().checked_add(info.delay) {
            let _ = proxy.send_event(UserEvent {
                when,
                cumulative_pass_nr: info.current_cumulative_pass_nr,
            });
        }
    });
    let window = Cell::new(None);
    let hover = Rc::new(PassivePointer::default());
    let mut desktop = Desktop {
        inner: Driver {
            ctx,
            viewport: viewport.with_decorations(true),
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

struct Driver<'a, F, A: Application> {
    ctx: Context,
    viewport: ViewportBuilder,
    create: Option<F>,
    window: &'a Cell<Option<WindowId>>,
    hover: Rc<PassivePointer>,
    surface: Option<Surface<A>>,
    repaint: Option<Instant>,
    result: super::Result,
}

struct Surface<A: Application> {
    window: Window,
    input: egui_winit::State,
    app: A,
    raster: raster::Raster,
    first_frame: bool,
    refresh_all: bool,
}

impl<F, A: Application> Driver<'_, F, A> {
    fn paint(&mut self, events: &ActiveEventLoop) {
        self.repaint = None;
        let Some(surface) = &mut self.surface else {
            return;
        };
        if let Err(error) = surface.draw(events, &self.ctx) {
            if surface.first_frame {
                self.result = Err(error.into());
                events.exit();
            } else {
                // Retry the entire image after a transient RDP disconnect.
                surface.refresh_all = true;
                self.repaint = Some(Instant::now() + Duration::from_millis(500));
            }
        }
    }
}

impl<A: Application, F: FnOnce(&Context) -> A> ApplicationHandler<UserEvent> for Driver<'_, F, A> {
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
        app.app().pointer = self.hover.clone();
        app.app().renderer_info = Some(ui_diagnostics::renderer_ready(&window));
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
        let UserEvent {
            when,
            cumulative_pass_nr,
        } = event;
        // Ignore timers superseded by a more recent pass.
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

impl<A: Application> Surface<A> {
    // Keep polling database workers and autosave without painting or draining
    // keyboard and pointer input while Windows suppresses WM_PAINT.
    fn background(&mut self, events: &ActiveEventLoop, ctx: &Context) {
        let info = viewport_info(&mut self.input);
        egui_winit::update_viewport_info(info, ctx, &self.window, false);
        let output = ctx.run_logic(self.input.egui_input(), |ctx| self.app.logic(ctx));
        if self.app.app().exit {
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
        ui_diagnostics::begin_frame();
        self.app.raw_input_hook(ctx, &mut input);
        let closing = input.viewport().close_requested();
        let mut output = ctx.run_ui(input, |ui| {
            self.app.logic(ui.ctx());
            self.app.ui(ui);
        });
        ui_diagnostics::end_frame(&output);
        let root = output.viewport_output.remove(&ViewportId::ROOT).unwrap();
        if closing && !root.commands.contains(&ViewportCommand::CancelClose) {
            output.textures_delta.clear();
            events.exit();
            return Ok(());
        }
        self.input.handle_platform_output_with_event_loop(
            &self.window,
            events,
            output.platform_output,
        );
        let info = viewport_info(&mut self.input);
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(ctx, info, root.commands, &self.window, &mut actions);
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
                .render_damage(size, scale, clear, meshes, &output.textures_delta);
        output.textures_delta.clear();
        let rows = if self.refresh_all { 0..size[1] } else { rows };
        if !rows.is_empty() {
            self.refresh_all = !gdi::present(&self.window, size, pixels, rows)?;
        }
        self.first_frame = false;
        self.app.frame_finished();
        for action in actions {
            if let egui_winit::ActionRequested::Screenshot(callback) = action {
                callback.complete(std::sync::Arc::new(screenshot(size, pixels)));
            }
        }
        Ok(())
    }
}

// The smoke tests request screenshots explicitly. Normal frames keep the
// native bitmap format all the way to SetDIBitsToDevice.
fn screenshot(size: [usize; 2], pixels: &[u32]) -> egui::ColorImage {
    let colors = pixels
        .iter()
        .map(|pixel| {
            let [_, r, g, b] = pixel.to_be_bytes();
            egui::Color32::from_rgb(r, g, b)
        })
        .collect();
    egui::ColorImage::new(size, colors)
}

impl<A: Application> Drop for Surface<A> {
    fn drop(&mut self) {
        self.app.app().on_exit();
    }
}
