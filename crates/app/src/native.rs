//! Coalesce redundant input before eframe schedules a whole-window redraw.
//! Window cursor events carry the absolute positions used for hit testing.
//! DBear doesn't need a second stream of relative device motion events.
use crate::model::{App, PassiveArea, PassivePointer};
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

const TREE_REST: Duration = Duration::from_millis(100);
// Show the destination after a short pause, or while aiming slowly at
// a control. Fast sweeps need no intermediate paints.
const HOVER_REST: Duration = Duration::from_millis(24);
const HOVER_DWELL: Duration = Duration::from_millis(40);
const HOVER_RADIUS: f32 = 6.;

pub fn run(
    events: &mut EventLoop<UserEvent>,
    mut options: eframe::NativeOptions,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> App,
) -> eframe::Result {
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
        options.renderer = eframe::Renderer::Glow;
        result = try_run(events, options.clone(), |cc| {
            Some(create.take().unwrap()(cc))
        });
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
            app.pointer = hover.clone();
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
    dwell: Option<(egui::Pos2, Instant)>,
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
                        // Close any old tooltip once, then stay idle across
                        // rows. Only the final position needs another paint.
                        if !hover.moving_in_tree.replace(true) {
                            send(event.clone());
                        }
                        self.pending = Some(event);
                        self.settle = Some(now + TREE_REST);
                        return;
                    }
                    Some(PassiveArea::Text(area) | PassiveArea::Hover(area))
                        if area.contains(pos) =>
                    {
                        // The OS draws the cursor. Until a click or modifier
                        // the same control has nothing new to paint.
                        self.pending = Some(event);
                        self.settle = None;
                        return;
                    }
                    Some(PassiveArea::Hover(_) | PassiveArea::Moving) => {
                        if hover.area.replace(Some(PassiveArea::Moving))
                            != Some(PassiveArea::Moving)
                        {
                            send(event.clone());
                        }
                        let dwell = self.dwell.get_or_insert((pos, now + HOVER_DWELL));
                        if dwell.0.distance_sq(pos) > HOVER_RADIUS * HOVER_RADIUS {
                            *dwell = (pos, now + HOVER_DWELL);
                        }
                        self.settle = Some(dwell.1.min(now + HOVER_REST));
                        self.pending = Some(event);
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
        self.dwell = None;
        hover.area.set(None);
        hover.moving_in_tree.set(false);
    }

    fn flush(&mut self, hover: &PassivePointer, mut send: impl FnMut(WindowEvent)) {
        self.settle = None;
        self.dwell = None;
        if hover.area.get() == Some(PassiveArea::Moving) {
            hover.area.set(None);
        }
        hover.moving_in_tree.set(false);
        if let Some(event) = self.pending.take() {
            send(event);
        }
    }
}

struct Desktop<'a> {
    inner: eframe::EframeWinitApplication<'a>,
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

impl ApplicationHandler<UserEvent> for Desktop<'_> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        events.listen_device_events(DeviceEvents::Never);
        self.inner.resumed(events);
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if Some(id) != self.window.get() {
            self.inner.window_event(events, id, event);
            return;
        }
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
        self.inner.new_events(events, cause);
        if let Some(due) = self.pointer.settle
            && Instant::now() >= due
            && let Some(id) = self.window.get()
        {
            self.pointer.flush(self.hover, |event| {
                self.inner.window_event(events, id, event)
            });
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.inner.about_to_wait(events);
        if let Some(due) = self.pointer.settle {
            match events.control_flow() {
                ControlFlow::Poll => {}
                ControlFlow::WaitUntil(t) if t <= due => {}
                _ => events.set_control_flow(ControlFlow::WaitUntil(due)),
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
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
    fn motion_within_a_control_is_idle_and_a_sweep_only_paints_its_endpoints() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Hover(region())));
        let start = Instant::now();
        let mut sent = vec![];
        for i in 0..1000 {
            pointer.handle(
                start + Duration::from_millis(i),
                &hover,
                moved(100. + (i % 120) as f64, 180.),
                |e| sent.push(e),
            );
        }
        assert!(sent.is_empty());
        assert!(pointer.settle.is_none());
        for i in 0..1000 {
            let now = start + Duration::from_millis(1000 + i * 8);
            let event = moved(400. + (i * 9 % 400) as f64, 180.);
            pointer.handle(now, &hover, event, |e| sent.push(e));
            assert_eq!(pointer.settle, Some(now + HOVER_REST));
        }
        assert_eq!(sent, [moved(400., 180.)]);
        assert_eq!(hover.area.get(), Some(PassiveArea::Moving));
        pointer.flush(&hover, |e| sent.push(e));
        assert_eq!(sent[1], moved(400. + (999 * 9 % 400) as f64, 180.));
        assert!(hover.area.get().is_none());
    }

    #[test]
    fn slow_aim_settles_without_stopping_and_click_does_not_wait_for_a_frame() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(PassiveArea::Hover(region())));
        let start = Instant::now();
        let mut sent = vec![];
        for i in 0..5 {
            let now = start + Duration::from_millis(i * 8);
            pointer.handle(now, &hover, moved(400. + i as f64, 180.), |e| sent.push(e));
        }
        assert_eq!(pointer.settle, Some(start + HOVER_DWELL));
        let click = WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        for event in [click.clone(), moved(500., 180.), moved(600., 180.)] {
            pointer.handle(start + HOVER_DWELL, &hover, event, |e| sent.push(e));
        }
        assert_eq!(
            sent,
            [
                moved(400., 180.),
                moved(404., 180.),
                click,
                moved(500., 180.),
                moved(600., 180.)
            ]
        );
        assert!(pointer.settle.is_none());
        assert!(pointer.dwell.is_none());
    }

    #[test]
    fn leaving_cancels_a_sweep_and_ctrl_uses_the_latest_point() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        let now = Instant::now();
        let mut sent = vec![];
        let left = WindowEvent::CursorLeft {
            device_id: DeviceId::dummy(),
        };
        let ctrl = WindowEvent::ModifiersChanged(winit::keyboard::ModifiersState::CONTROL.into());
        for interrupt in [left.clone(), ctrl.clone()] {
            hover.area.set(Some(PassiveArea::Hover(region())));
            for event in [moved(400., 100.), moved(450., 110.), interrupt] {
                pointer.handle(now, &hover, event, |e| sent.push(e));
            }
            assert!(pointer.settle.is_none() && pointer.pending.is_none());
            assert!(hover.area.get().is_none());
        }
        assert_eq!(
            sent,
            [
                moved(400., 100.),
                left,
                moved(400., 100.),
                moved(450., 110.),
                ctrl
            ]
        );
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
