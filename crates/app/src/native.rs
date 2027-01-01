//! Filter redundant input before scheduling a redraw.
//! Window cursor events carry the absolute positions used for hit testing.
//! DBear doesn't need a second stream of relative device motion events.
use crate::model::{App, PassivePointer};
use crate::ui_diagnostics;
use std::{cell::Cell, time::Instant};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop},
    keyboard::Key,
    window::WindowId,
};

#[path = "native/software.rs"]
pub(crate) mod software;

pub(crate) type Result = std::result::Result<(), Box<dyn std::error::Error>>;

pub(crate) struct UserEvent {
    when: Instant,
    cumulative_pass_nr: u64,
}

/// Production and the scripted UI checks share the same event loop and surface.
pub(crate) trait Application {
    fn app(&mut self) -> &mut App;

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app().raw_input_hook(ctx, input);
    }

    fn logic(&mut self, ctx: &egui::Context) {
        self.app().run_logic(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        self.app().draw_ui(ui);
    }

    fn frame_finished(&mut self) {}
}

impl Application for App {
    fn app(&mut self) -> &mut App {
        self
    }
}

pub(crate) fn run<A: Application>(
    viewport: egui::ViewportBuilder,
    create: impl FnOnce(&egui::Context) -> A,
) -> Result {
    let mut builder = EventLoop::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        // The default Quit item calls NSApplication.terminate directly,
        // bypassing the transaction and workspace review in the DBear menu.
        builder.with_default_menu(false);
    }
    let mut events = builder.build()?;
    software::run(&mut events, viewport, create)
}

#[derive(Default)]
struct Pointer {
    pending: Option<WindowEvent>,
}

impl Pointer {
    fn handle(
        &mut self,
        hover: &PassivePointer,
        event: WindowEvent,
        mut send: impl FnMut(WindowEvent),
    ) {
        match &event {
            WindowEvent::CursorMoved { position, .. } => {
                let pos = egui::pos2(position.x as f32, position.y as f32);
                if hover.area.get().is_some_and(|area| area.contains(pos)) {
                    // Only skip moves that keep the same hit. Reuse the latest
                    // coordinates when input or a layout change needs them.
                    self.pending = Some(event);
                    return;
                }
                self.cancel(hover);
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Destroyed => self.cancel(hover),
            _ => {
                // Flush before any action and invalidate until a new hit
                // test. A drag can start before egui sees the button press.
                self.flush(&mut send);
                hover.area.set(None);
            }
        }
        send(event);
    }

    fn cancel(&mut self, hover: &PassivePointer) {
        self.pending = None;
        hover.area.set(None);
    }

    fn flush(&mut self, mut send: impl FnMut(WindowEvent)) {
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
                self.pointer
                    .flush(|event| self.inner.window_event(events, id, event));
            }
            return;
        }
        self.pointer.handle(self.hover, event, |event| {
            self.inner.window_event(events, id, event);
        });
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        let _trace = ui_diagnostics::native_callback();
        self.inner.new_events(events, cause);
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let _trace = ui_diagnostics::native_callback();
        let previous = self.hover.area.get();
        self.inner.about_to_wait(events);
        // The renderer may have drawn an app-initiated frame in this callback.
        if previous != self.hover.area.get()
            && self.pointer.pending.is_some()
            && let Some(id) = self.window.get()
        {
            self.pointer
                .flush(|event| self.inner.window_event(events, id, event));
            events.set_control_flow(ControlFlow::Poll);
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

    #[test]
    fn toolbar_hover_updates_immediately_at_button_boundaries() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile::default()],
                ..Default::default()
            }),
        );
        app.selected = Some(0);
        let hover = app.pointer.clone();
        let mut render = |x, y| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), egui::vec2(800., 550.))),
                    events: vec![egui::Event::PointerMoved(pos2(x, y))],
                    ..Default::default()
                },
                |ui| app.draw_ui(ui),
            )
            .drop_without_applying_deltas();
        };
        render(700., 450.);
        let mut pointer = Pointer::default();
        for (x, y, immediate) in [
            (111., 20., true), // Arquivo
            (112., 20., false),
            (170., 20., true), // Exibir
            (774., 20., true), // Fechar
            (775., 20., false),
            (774., 80., true), // Leave the title bar.
            (349., 52., true), // Toggle the Explorer.
            (350., 52., false),
            (379., 52., true), // New connection on the main toolbar.
            (311., 52., true), // New connection in the Explorer header.
            (312., 52., false),
            (284., 52., true), // Refresh the catalog.
        ] {
            let event = moved(f64::from(x), f64::from(y));
            let mut sent = Vec::new();
            pointer.handle(&hover, event.clone(), |e| sent.push(e));
            assert_eq!(sent, immediate.then_some(event).as_slice(), "({x}, {y})");
            if immediate {
                render(x, y);
            }
        }
    }

    #[test]
    fn crossing_a_control_boundary_delivers_the_current_position_immediately() {
        let mut pointer = Pointer::default();
        let hover = PassivePointer::default();
        hover.area.set(Some(region()));
        let mut sent = vec![];
        for event in [moved(319., 180.), moved(321., 180.), moved(325., 180.)] {
            pointer.handle(&hover, event, |event| sent.push(event));
        }
        assert_eq!(sent, [moved(321., 180.), moved(325., 180.)]);
        assert!(pointer.pending.is_none());
    }

    #[test]
    fn movement_inside_one_target_keeps_the_latest_point_for_the_next_action() {
        for action in [
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state: ElementState::Pressed,
                button: MouseButton::Right,
            },
            WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: winit::event::MouseScrollDelta::LineDelta(0., -1.),
                phase: winit::event::TouchPhase::Moved,
            },
        ] {
            let mut pointer = Pointer::default();
            let hover = PassivePointer::default();
            hover.area.set(Some(region()));
            let mut sent = vec![];
            for n in 0..1000 {
                pointer.handle(&hover, moved(100., 100. + (n % 500) as f64), |event| {
                    sent.push(event)
                });
            }
            assert!(sent.is_empty());
            pointer.handle(&hover, action.clone(), |event| sent.push(event));
            assert_eq!(sent, [moved(100., 599.), action]);
            assert!(pointer.pending.is_none());
            assert!(hover.area.get().is_none());
        }
    }

    #[test]
    fn leaving_the_region_or_window_cancels_the_old_position() {
        for exit in [
            moved(500., 210.),
            WindowEvent::CursorLeft {
                device_id: DeviceId::dummy(),
            },
        ] {
            let mut pointer = Pointer::default();
            let hover = PassivePointer::default();
            hover.area.set(Some(region()));
            let mut sent = vec![];
            for event in [moved(120., 212.), moved(130., 300.), exit.clone()] {
                pointer.handle(&hover, event, |e| sent.push(e));
            }
            pointer.flush(|event| sent.push(event));
            assert_eq!(sent, [exit]);
            assert!(hover.area.get().is_none());
        }
    }
}
