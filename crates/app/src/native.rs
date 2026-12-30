//! Coalesce redundant input before eframe schedules a whole-window redraw.
//! Window cursor events carry the absolute positions used for hit testing.
//! DBear doesn't need a second stream of relative device motion events.
use crate::model::{App, PassiveArea, PassivePointer};
use crate::ui_diagnostics;
use eframe::UserEvent;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop},
    keyboard::Key,
    platform::run_on_demand::EventLoopExtRunOnDemand,
    window::WindowId,
};

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod software;

const TREE_REST: Duration = Duration::from_millis(100);
const HOVER_REST: Duration = Duration::from_millis(48);

pub fn run(
    events: &mut EventLoop<UserEvent>,
    mut options: eframe::NativeOptions,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> App,
) -> eframe::Result {
    if let Some(renderer) = ui_diagnostics::requested_renderer() {
        options.renderer = renderer;
        // Compare the same native frame across both backends. Early Windows
        // GL drivers can clip the client area with custom decorations.
        if cfg!(windows) {
            options.viewport = options.viewport.with_decorations(true);
        }
        return try_run(events, options, |cc| Some(create(cc)));
    }
    // WGPU can succeed with a CPU rasterizer even when the display driver
    // provides accelerated OpenGL. Try it before accepting software rendering.
    // Never start a second workspace after the first has been created.
    let mut create = Some(create);
    let mut software = false;
    let mut result = try_run(events, options.clone(), |cc| {
        if cc.wgpu_render_state.as_ref().is_some_and(|state| {
            state.adapter.get_info().device_type == eframe::wgpu::DeviceType::Cpu
        }) {
            software = true;
            return None;
        }
        Some(create.take().unwrap()(cc))
    });
    if result.is_err() && create.is_some() {
        let mut glow_options = options.clone();
        glow_options.renderer = eframe::Renderer::Glow;
        // Older Windows OpenGL drivers reserve caption space in the drawable
        // even when winit extends the client area over the caption.
        if cfg!(windows) {
            glow_options.viewport = glow_options.viewport.with_decorations(true);
        }
        result = try_run(events, glow_options, |cc| Some(create.take().unwrap()(cc)));
    }
    if result.is_err()
        && software
        && let Some(create) = create
    {
        options.renderer = eframe::Renderer::Wgpu;
        return try_run(events, options, |cc| Some(create(cc)));
    }
    result
}

fn try_run(
    events: &mut EventLoop<UserEvent>,
    options: eframe::NativeOptions,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> Option<App>,
) -> eframe::Result {
    let window = Cell::new(None);
    let hover = Rc::new(PassivePointer::default());
    let inner = eframe::create_native(
        "DBear",
        options,
        Box::new(|cc| {
            let Some(mut app) = create(cc) else {
                return Err("Adaptador gráfico por software.".into());
            };
            window.set(cc.winit_window().map(|w| w.id()));
            app.native_frame = cc.winit_window().is_some_and(|w| w.is_decorated());
            app.pointer = hover.clone();
            app.renderer_info = cc
                .winit_window()
                .and_then(|w| ui_diagnostics::renderer_ready(w, Some(cc)));
            Ok(Box::new(app))
        }),
        events,
    );
    let mut desktop = Desktop {
        inner,
        window: &window,
        hover: &hover,
        pointer: Pointer::default(),
        release: None,
    };
    events.run_app_on_demand(&mut desktop)?;
    // create_native keeps backend errors internal. Detect startup failure
    // before deciding whether to try the next renderer.
    if window.get().is_none() {
        return Err(eframe::Error::AppCreation(
            "Falha ao iniciar a janela do DBear.".into(),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Pointer {
    pending: Option<WindowEvent>,
    settle: Option<Instant>,
}

impl Pointer {
    fn handle(
        &mut self,
        now: Instant,
        hover: &PassivePointer,
        event: WindowEvent,
        mut send: impl FnMut(WindowEvent),
    ) {
        match &event {
            WindowEvent::CursorMoved { position, .. } => {
                let pos = egui::pos2(position.x as f32, position.y as f32);
                match hover.area.get() {
                    Some(PassiveArea::Tree(area)) if area.contains(pos) => {
                        hover.crossing_controls.set(false);
                        // Close any old tooltip once, then stay idle across
                        // rows. Only the final position needs another paint.
                        if !hover.moving_in_tree.replace(true) {
                            send(event.clone());
                        }
                        self.pending = Some(event);
                        self.settle = Some(now + TREE_REST);
                        return;
                    }
                    Some(
                        PassiveArea::Text(area) | PassiveArea::Hover(area) | PassiveArea::Tab(area),
                    ) if area.contains(pos) => {
                        // The OS draws the cursor. Until a click or modifier
                        // the same control has nothing new to paint.
                        self.pending = Some(event);
                        // A tooltip timer may have fired while we were away.
                        // Finish the crossing at rest even if we came back.
                        if hover.crossing_controls.get()
                            && matches!(hover.area.get(), Some(PassiveArea::Hover(_)))
                        {
                            self.settle = Some(now + HOVER_REST);
                        } else {
                            hover.crossing_controls.set(false);
                            self.settle = None;
                        }
                        return;
                    }
                    // GDI updates the strip on entry, exit and every change
                    // of target. Motion inside a tab or its X stays passive.
                    Some(PassiveArea::Tab(_)) => self.cancel(hover),
                    Some(_) if hover.tab_strip.get().is_some_and(|r| r.contains(pos)) => {
                        self.cancel(hover);
                    }
                    Some(_) if hover.defer_hover.get() => {
                        // Over RDP or with a CPU adapter, painting each crossed
                        // control can occupy the renderer longer than the whole
                        // gesture. Keep the real cursor and resolve the final
                        // hover after a short pause. Actions flush immediately.
                        hover.crossing_controls.set(true);
                        self.pending = Some(event);
                        self.settle = Some(now + HOVER_REST);
                        return;
                    }
                    _ => self.cancel(hover),
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Destroyed => self.cancel(hover),
            _ => {
                // Flush before any action and invalidate until a new hit
                // test. A drag can start before egui sees the button press.
                self.flush(hover, &mut send);
                hover.area.set(None);
            }
        }
        send(event);
    }

    fn cancel(&mut self, hover: &PassivePointer) {
        self.pending = None;
        self.settle = None;
        hover.area.set(None);
        hover.moving_in_tree.set(false);
        hover.crossing_controls.set(false);
    }

    fn rested(&mut self, cause: StartCause, now: Instant) -> bool {
        let Some(due) = self.settle else {
            return false;
        };
        if now < due {
            return false;
        }
        // Software presentation can block for longer than the entire hover
        // delay. Give queued input a chance to run before treating that as
        // idle time. A click or wheel still flushes the position directly.
        if let StartCause::ResumeTimeReached { start, .. } = cause
            && start < due
        {
            return true;
        }
        self.settle = Some(now + Duration::from_millis(8));
        false
    }

    fn flush(&mut self, hover: &PassivePointer, mut send: impl FnMut(WindowEvent)) {
        self.settle = None;
        hover.moving_in_tree.set(false);
        hover.crossing_controls.set(false);
        if let Some(event) = self.pending.take() {
            send(event);
        }
    }
}

struct Desktop<'a, T> {
    inner: T,
    window: &'a Cell<Option<WindowId>>,
    hover: &'a PassivePointer,
    pointer: Pointer,
    release: Option<WindowEvent>,
}

// Releasing a plain character doesn't change the displayed text. Still
// deliver the release in order, before the next event or redraw, so egui
// can reset its repeat state even for two consecutive identical letters.
fn batch_release(key: &Key, state: ElementState, synthetic: bool) -> bool {
    !synthetic && state == ElementState::Released && matches!(key, Key::Character(_))
}

impl<T: ApplicationHandler<UserEvent>> ApplicationHandler<UserEvent> for Desktop<'_, T> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let _trace = ui_diagnostics::native_callback();
        events.listen_device_events(DeviceEvents::Never);
        self.inner.resumed(events);
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if Some(id) != self.window.get() {
            self.inner.window_event(events, id, event);
            return;
        }
        let _trace = ui_diagnostics::native_callback();
        ui_diagnostics::window_event(&event);
        if let Some(release) = self.release.take() {
            self.inner.window_event(events, id, release);
        }
        if let WindowEvent::KeyboardInput {
            event: key,
            is_synthetic,
            ..
        } = &event
            && batch_release(&key.logical_key, key.state, *is_synthetic)
            && self.pointer.pending.is_none()
        {
            self.release = Some(event);
            return;
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            let previous = self.hover.area.get();
            self.inner.window_event(events, id, event);
            // The window can change under a stationary pointer, e.g. when
            // completion opens or incoming results resize the editor.
            if previous != self.hover.area.get() && self.pointer.pending.is_some() {
                self.pointer.flush(self.hover, |event| {
                    self.inner.window_event(events, id, event)
                });
            }
            return;
        }
        self.pointer
            .handle(Instant::now(), self.hover, event, |event| {
                self.inner.window_event(events, id, event);
            });
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        let _trace = ui_diagnostics::native_callback();
        self.inner.new_events(events, cause);
        if self.pointer.rested(cause, Instant::now())
            && let Some(id) = self.window.get()
        {
            self.pointer.flush(self.hover, |event| {
                self.inner.window_event(events, id, event)
            });
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let _trace = ui_diagnostics::native_callback();
        let previous = self.hover.area.get();
        self.inner.about_to_wait(events);
        // GDI may have drawn an app-initiated frame in this callback.
        if previous != self.hover.area.get()
            && self.pointer.pending.is_some()
            && let Some(id) = self.window.get()
        {
            self.pointer.flush(self.hover, |event| {
                self.inner.window_event(events, id, event)
            });
            events.set_control_flow(ControlFlow::Poll);
        }
        if let Some(due) = self.pointer.settle {
            match events.control_flow() {
                ControlFlow::Poll => {}
                ControlFlow::WaitUntil(t) if t <= due => {}
                _ => events.set_control_flow(ControlFlow::WaitUntil(due)),
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
        let _trace = ui_diagnostics::native_callback();
        self.inner.user_event(events, event);
    }

    fn suspended(&mut self, events: &ActiveEventLoop) {
        if let Some(release) = self.release.take()
            && let Some(id) = self.window.get()
        {
            self.inner.window_event(events, id, release);
        }
        self.pointer.cancel(self.hover);
        self.inner.suspended(events);
    }

    fn exiting(&mut self, events: &ActiveEventLoop) {
        self.inner.exiting(events);
    }

    fn memory_warning(&mut self, events: &ActiveEventLoop) {
        self.inner.memory_warning(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2};
    use winit::event::{DeviceId, MouseButton};
    use winit::keyboard::NamedKey;

    #[test]
    fn only_character_releases_can_wait_for_the_next_event() {
        let letter = Key::Character("ç".into());
        assert!(batch_release(&letter, ElementState::Released, false));
        assert!(!batch_release(&letter, ElementState::Pressed, false));
        assert!(!batch_release(&letter, ElementState::Released, true));
        for named in [
            NamedKey::Control,
            NamedKey::Shift,
            NamedKey::Enter,
            NamedKey::Tab,
        ] {
            assert!(!batch_release(
                &Key::Named(named),
                ElementState::Released,
                false
            ));
        }
    }

    fn moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: (x, y).into(),
        }
    }

    fn region() -> Rect {
        Rect::from_min_max(pos2(8., 80.), pos2(320., 700.))
    }

    fn tree() -> PassivePointer {
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Tree(region())));
        hover
    }

    #[test]
    fn sweeping_profiles_and_empty_space_only_delivers_the_position_needed_for_a_click() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: (0..3)
                    .map(|i| database::Profile {
                        name: format!("Perfil {i}"),
                        engine: database::Engine::Oracle,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }),
        );
        app.settings_writer = None;
        app.new_tab(None, String::new(), Some(0));
        let hover = app.pointer.clone();
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(1366., 768.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
            .drop_without_applying_deltas();
        };
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos2(100., 100.))]);
        let mut pointer = Pointer::default();
        let start = Instant::now();
        let mut forwarded = 0;
        for n in 0..1000 {
            // Cross three collapsed profiles, the gaps and the blank area below.
            let y = 80. + (n * 7 % 320) as f64;
            pointer.handle(
                start + Duration::from_millis(n * 8),
                &hover,
                moved(100., y),
                |_| {
                    forwarded += 1;
                    frame(vec![egui::Event::PointerMoved(pos2(100., y as f32))]);
                },
            );
        }
        assert_eq!(forwarded, 0);
        assert!(pointer.settle.is_none());
        let pos = pos2(100., 220.);
        pointer.handle(start, &hover, moved(100., 220.), |_| panic!("passive move"));
        let click = WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        let mut sent = vec![];
        pointer.handle(start, &hover, click.clone(), |event| sent.push(event));
        assert_eq!(sent, [moved(100., 220.), click]);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(vec![button(false)]);
        assert_eq!(app.selected, Some(2));
    }

    #[test]
    fn crossing_a_control_boundary_delivers_the_current_position_immediately() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Hover(region())));
        let now = Instant::now();
        let mut sent = vec![];
        for event in [moved(319., 180.), moved(321., 180.), moved(325., 180.)] {
            pointer.handle(now, &hover, event, |event| sent.push(event));
        }
        assert_eq!(sent, [moved(321., 180.), moved(325., 180.)]);
        assert!(pointer.pending.is_none());
        assert!(pointer.settle.is_none());
    }

    #[test]
    fn gdi_tab_hover_crosses_immediately_but_reuses_the_same_button() {
        let hover = PassivePointer::default();
        hover.defer_hover.set(true);
        hover
            .tab_strip
            .set(Some(Rect::from_min_max(pos2(340., 63.), pos2(880., 95.))));
        hover.area.set(Some(PassiveArea::Hover(region())));
        let mut pointer = Pointer::default();
        let mut sent = Vec::new();
        let start = Instant::now();
        let mut move_to = |x, y| pointer.handle(start, &hover, moved(x, y), |e| sent.push(e));
        move_to(555., 410.); // deferred workspace motion
        move_to(356., 80.);
        hover.area.set(Some(PassiveArea::Tab(Rect::from_min_max(
            pos2(340., 63.),
            pos2(430., 95.),
        ))));
        for x in 357..430 {
            move_to(x as f64, 80.);
        }
        move_to(442., 80.); // close button
        hover.area.set(Some(PassiveArea::Tab(Rect::from_min_max(
            pos2(430., 63.),
            pos2(453., 95.),
        ))));
        move_to(444., 80.);
        move_to(455., 80.); // next tab
        hover.area.set(Some(PassiveArea::Tab(Rect::from_min_max(
            pos2(453., 63.),
            pos2(550., 95.),
        ))));
        move_to(456., 135.); // exit
        assert_eq!(
            sent,
            [
                moved(356., 80.),
                moved(442., 80.),
                moved(455., 80.),
                moved(456., 135.)
            ]
        );
        assert!(pointer.pending.is_none() && pointer.settle.is_none());
        assert!(!hover.crossing_controls.get());
    }

    #[test]
    fn remote_hover_waits_for_rest_across_controls_but_never_for_actions() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Hover(region())));
        hover.defer_hover.set(true);
        let start = Instant::now();
        let mut sent = vec![];
        for n in 0..1000 {
            let now = start + Duration::from_millis(n * 8);
            pointer.handle(now, &hover, moved(400. + (n % 600) as f64, 50.), |event| {
                sent.push(event)
            });
            assert_eq!(pointer.settle, Some(now + HOVER_REST));
        }
        assert!(sent.is_empty());
        pointer.flush(&hover, |event| sent.push(event));
        assert_eq!(sent, [moved(799., 50.)]);
        let now = start + Duration::from_secs(9);
        hover.area.set(Some(PassiveArea::Hover(region())));
        let click = WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        for event in [
            moved(350., 60.),
            moved(375., 70.),
            click.clone(),
            moved(390., 80.),
        ] {
            pointer.handle(now, &hover, event, |event| sent.push(event));
        }
        assert_eq!(sent[1..], [moved(375., 70.), click, moved(390., 80.)]);
        assert!(pointer.settle.is_none());
        assert!(pointer.pending.is_none());
    }

    #[test]
    fn returning_to_the_same_control_cancels_the_remote_hover_timer() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Text(region())));
        hover.defer_hover.set(true);
        let now = Instant::now();
        for event in [moved(350., 60.), moved(80., 140.)] {
            pointer.handle(now, &hover, event, |_| panic!("passive move"));
        }
        assert!(pointer.settle.is_none());
        assert_eq!(pointer.pending, Some(moved(80., 140.)));
    }

    #[test]
    fn a_slow_frame_is_not_a_pause_in_pointer_motion() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Hover(region())));
        hover.defer_hover.set(true);
        let start = Instant::now();
        pointer.handle(start, &hover, moved(350., 50.), |_| panic!("passive move"));
        let painted = start + Duration::from_millis(110);
        assert!(!pointer.rested(
            StartCause::ResumeTimeReached {
                start: painted,
                requested_resume: start + HOVER_REST,
            },
            painted,
        ));
        assert!(pointer.settle.unwrap() > painted);
        pointer.handle(painted, &hover, moved(500., 50.), |_| {
            panic!("passive move")
        });
        let due = painted + HOVER_REST;
        assert!(pointer.rested(
            StartCause::ResumeTimeReached {
                start: painted,
                requested_resume: due,
            },
            due,
        ));
        let mut sent = vec![];
        pointer.flush(&hover, |event| sent.push(event));
        assert_eq!(sent, [moved(500., 50.)]);
    }

    #[test]
    fn a_continuous_sweep_only_delivers_the_first_and_final_position() {
        let mut pointer = Pointer::default();
        let hover = tree();
        let mut sent = vec![];
        let start = Instant::now();
        for n in 0..1000 {
            let now = start + Duration::from_millis(n * 8);
            pointer.handle(
                now,
                &hover,
                moved(110., (90 + n * 19 % 600) as f64),
                |event| sent.push(event),
            );
            assert_eq!(pointer.settle, Some(now + TREE_REST));
            assert!(hover.moving_in_tree.get());
        }
        assert_eq!(sent, [moved(110., 90.)]);
        pointer.flush(&hover, |event| sent.push(event));
        assert_eq!(sent[1], moved(110., (90 + 999 * 19 % 600) as f64));
        assert!(!hover.moving_in_tree.get());
        assert!(pointer.settle.is_none());
    }

    #[test]
    fn pointer_keeps_latest_position_and_flushes_before_a_click() {
        let mut pointer = Pointer::default();
        let hover = tree();
        let now = Instant::now();
        let mut sent = vec![];
        for x in 101..110 {
            pointer.handle(now, &hover, moved(x as f64, 212.), |event| sent.push(event));
        }
        assert_eq!(sent, [moved(101., 212.)]);
        let click = WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Right,
        };
        pointer.handle(now, &hover, click.clone(), |event| sent.push(event));
        assert_eq!(sent[1..], [moved(109., 212.), click]);
        assert!(pointer.pending.is_none());
        assert!(hover.area.get().is_none());
    }

    #[test]
    fn text_motion_needs_no_timer_and_wheel_receives_the_final_point_first() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Text(region())));
        let mut sent = vec![];
        for n in 0..1000 {
            pointer.handle(now, &hover, moved(100., 100. + (n % 500) as f64), |event| {
                sent.push(event)
            });
        }
        assert!(sent.is_empty());
        assert!(pointer.settle.is_none());
        let wheel = WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: winit::event::MouseScrollDelta::LineDelta(0., -1.),
            phase: winit::event::TouchPhase::Moved,
        };
        pointer.handle(now, &hover, wheel.clone(), |event| sent.push(event));
        assert_eq!(sent, [moved(100., 599.), wheel]);
        assert!(hover.area.get().is_none());
    }

    #[test]
    fn leaving_the_region_or_window_cancels_the_old_position() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        for exit in [
            moved(500., 210.),
            WindowEvent::CursorLeft {
                device_id: DeviceId::dummy(),
            },
        ] {
            let hover = tree();
            let mut sent = vec![];
            for event in [moved(120., 212.), moved(130., 300.), exit.clone()] {
                pointer.handle(now, &hover, event, |e| sent.push(e));
            }
            pointer.flush(&hover, |e| sent.push(e));
            assert_eq!(sent, [moved(120., 212.), exit]);
            assert!(hover.area.get().is_none());
            assert!(!hover.moving_in_tree.get());
        }
    }
}
