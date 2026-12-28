//! Coalesce passive movement before eframe schedules a whole-window redraw.
//! Window cursor events carry the absolute positions used for hit testing.
//! DBear doesn't need a second stream of relative device motion events.
use crate::model::{App, TreeHover};
use eframe::UserEvent;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop},
    platform::run_on_demand::EventLoopExtRunOnDemand,
    window::WindowId,
};

const HOVER_FRAME: Duration = Duration::from_micros(16_667);

pub fn run(
    events: &mut EventLoop<UserEvent>,
    options: eframe::NativeOptions,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> App,
) -> eframe::Result {
    let window = Cell::new(None);
    let hover = Rc::new(Cell::new(None));
    let inner = eframe::create_native(
        "DBear",
        options,
        Box::new(|cc| {
            window.set(cc.winit_window().map(|w| w.id()));
            let mut app = create(cc);
            app.tree_hover = hover.clone();
            Ok(Box::new(app))
        }),
        events,
    );
    let mut desktop = Desktop {
        inner,
        window: &window,
        hover: &hover,
        pointer: Pointer::default(),
        hover_frame: None,
    };
    events.run_app_on_demand(&mut desktop)?;
    // create_native keeps backend errors internal. Detect startup failure
    // before main decides whether to try the other renderer.
    if window.get().is_none() {
        return Err(eframe::Error::AppCreation(
            "Falha ao iniciar a janela do DBear.".into(),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Pointer {
    pending: Option<(Instant, WindowEvent)>,
    last_move: Option<Instant>,
}

impl Pointer {
    fn handle(
        &mut self,
        now: Instant,
        hover: Option<TreeHover>,
        event: WindowEvent,
        mut send: impl FnMut(WindowEvent),
    ) {
        match &event {
            WindowEvent::CursorMoved { position, .. } => {
                // A newer absolute position supersedes the previous one.
                self.pending = None;
                let pos = egui::pos2(position.x as f32, position.y as f32);
                if let Some(tree) = hover
                    && tree.area.contains(pos)
                    && let Some(last) = self.last_move
                {
                    // Crossing rows still updates at up to 60 Hz. Inside a
                    // single target only the eventual tooltip needs the point.
                    let due = if tree.row.contains(pos) {
                        last + Duration::from_millis(100)
                    } else {
                        last + HOVER_FRAME
                    };
                    if now < due {
                        self.pending = Some((due, event));
                        return;
                    }
                }
                self.last_move = Some(now);
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Destroyed => {
                self.pending = None;
                self.last_move = None;
            }
            _ => {
                // Click, wheel, key, drag and window changes must see the
                // latest pointer first, even between two scheduled redraws.
                self.flush(now, &mut send);
                self.last_move = None;
            }
        }
        send(event);
    }

    fn flush(&mut self, now: Instant, mut send: impl FnMut(WindowEvent)) {
        if let Some((_, event)) = self.pending.take() {
            self.last_move = Some(now);
            send(event);
        }
    }
}

struct Desktop<'a> {
    inner: eframe::EframeWinitApplication<'a>,
    window: &'a Cell<Option<WindowId>>,
    hover: &'a Cell<Option<TreeHover>>,
    pointer: Pointer,
    hover_frame: Option<std::ops::RangeInclusive<Instant>>,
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
        let now = Instant::now();
        if matches!(event, WindowEvent::RedrawRequested) {
            self.inner.window_event(events, id, event);
            self.hover_frame = self
                .pointer
                .last_move
                .filter(|last| now.duration_since(*last) <= HOVER_FRAME * 2)
                .and(self.hover.get())
                .map(|_| now..=Instant::now());
            return;
        }
        // Invalidate immediately. More moves can arrive between button-down
        // and the first frame in which egui knows a drag has started.
        if !matches!(event, WindowEvent::CursorMoved { .. }) {
            self.hover.set(None);
            self.hover_frame = None;
        }
        self.pointer.handle(now, self.hover.get(), event, |event| {
            self.inner.window_event(events, id, event);
        });
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        self.inner.new_events(events, cause);
        let now = Instant::now();
        if let Some((due, _)) = &self.pointer.pending
            && now >= *due
            && let Some(id) = self.window.get()
        {
            self.pointer
                .flush(now, |event| self.inner.window_event(events, id, event));
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.inner.about_to_wait(events);
        if let Some((due, _)) = &self.pointer.pending {
            match events.control_flow() {
                ControlFlow::Poll => {}
                ControlFlow::WaitUntil(t) if t <= *due => {}
                _ => events.set_control_flow(ControlFlow::WaitUntil(*due)),
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, mut event: UserEvent) {
        // egui requests two follow-up paints per input. On fast displays
        // these would fill the gaps between moves with identical frames.
        // Only pace immediate requests made during the hover frame itself.
        // Actual input and later wakeups still go straight to eframe.
        match &mut event {
            UserEvent::RequestRepaint {
                when, viewport_id, ..
            } if *viewport_id == egui::ViewportId::ROOT => {
                if let Some(frame) = &self.hover_frame
                    && frame.contains(when)
                {
                    *when = (*when).max(*frame.start() + HOVER_FRAME);
                }
            }
            _ => {}
        }
        self.inner.user_event(events, event);
    }

    fn suspended(&mut self, events: &ActiveEventLoop) {
        self.pointer = Pointer::default();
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
    use winit::event::{DeviceId, ElementState, MouseButton};

    fn moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: (x, y).into(),
        }
    }

    fn tree() -> Option<TreeHover> {
        Some(TreeHover {
            row: Rect::from_min_max(pos2(8., 200.), pos2(320., 220.)),
            area: Rect::from_min_max(pos2(8., 80.), pos2(320., 700.)),
        })
    }

    #[test]
    fn pointer_keeps_latest_position_and_flushes_before_a_click() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        let mut sent = vec![];
        for x in 101..110 {
            pointer.handle(now, tree(), moved(x as f64, 212.), |event| sent.push(event));
        }
        assert_eq!(sent, [moved(101., 212.)]);
        let click = WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Right,
        };
        pointer.handle(now, tree(), click.clone(), |event| sent.push(event));
        assert_eq!(sent[1..], [moved(109., 212.), click]);
        assert!(pointer.pending.is_none());
    }

    #[test]
    fn crossing_rows_shortens_the_delay_and_leaving_cancels_it() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        let mut sent = vec![];
        let mut send = |e| sent.push(e);
        pointer.handle(now, tree(), moved(100., 210.), &mut send);
        pointer.handle(now, tree(), moved(110., 210.), &mut send);
        let in_row = pointer.pending.as_ref().unwrap().0;
        pointer.handle(now, tree(), moved(110., 245.), &mut send);
        let across = pointer.pending.as_ref().unwrap().0;
        assert!(across < in_row && across - now <= Duration::from_millis(17));
        pointer.flush(across, &mut send);
        pointer.handle(across, tree(), moved(150., 260.), &mut send);
        pointer.handle(across, tree(), moved(500., 100.), &mut send);
        assert!(pointer.pending.is_none());
        pointer.handle(across, None, moved(501., 100.), &mut send);
        pointer.handle(across, tree(), moved(110., 218.), &mut send);
        let leave = WindowEvent::CursorLeft {
            device_id: DeviceId::dummy(),
        };
        pointer.handle(across, tree(), leave.clone(), &mut send);
        assert!(pointer.pending.is_none());
        assert_eq!(
            sent,
            [
                moved(100., 210.),
                moved(110., 245.),
                moved(500., 100.),
                moved(501., 100.),
                leave
            ]
        );
    }
}
