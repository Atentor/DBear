//! Optional timings for the production window. Only fixed labels and numeric work
//! counters cross to the writer thread. No input value or document identity is stored.

use serde::Serialize;
use std::{
    cell::RefCell,
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use winit::{
    event::{ElementState, Ime, MouseButton, WindowEvent},
    keyboard::{Key, NamedKey},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Poll,
    Recovery,
    Catalog,
    Editor,
    PrepareEditor,
    Grid,
    OpenScript,
    FileDialog,
    FileRead,
    FileWrite,
    DefinitionQueue,
    Definition,
    DefinitionPrepare,
    WorkspaceLoad,
    Restore,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TabSource {
    Bar,
    Menu,
    Shortcut,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum InputKind {
    PointerPress,
    PointerRelease,
    PointerDrag,
    Key,
    ImeCommit,
}

#[derive(Default)]
struct Trace {
    next_frame: u64,
    building: Option<Frame>,
    output: Option<ReadyFrame>,
    inputs: Vec<Input>,
    abandoned_inputs: usize,
    dragging: bool,
    next_memory_sample: Option<Instant>,
}

struct Input {
    kind: InputKind,
    at: Instant,
    qpc: Option<i64>,
    first_frame: u64,
    first_begin: Option<Instant>,
    selection: Option<(TabSource, Instant)>,
}

struct Frame {
    started: Instant,
    start_qpc: Option<i64>,
    passes: usize,
    tab_matches_editor: bool,
    editor_changed: bool,
    cache_hits: usize,
    cache_misses: usize,
    stages: Vec<Work>,
}

#[derive(Serialize)]
struct Work {
    stage: Stage,
    duration_us: u64,
    calls: usize,
    items: usize,
    bytes: usize,
}

struct ReadyFrame {
    id: u64,
    frame: Frame,
    ready: Instant,
    ready_qpc: Option<i64>,
    pixels_per_point: f32,
    inputs: Vec<Input>,
}

#[derive(Serialize)]
struct Action {
    kind: InputKind,
    source: Option<TabSource>,
    input_qpc: Option<i64>,
    frames: u64,
    to_begin_us: u64,
    to_selection_us: Option<u64>,
    to_pre_paint_us: u64,
    to_backend_return_us: u64,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Record {
    Capture {
        version: &'static str,
        pid: u32,
        arch: &'static str,
        debug_assertions: bool,
        qpc_hz: Option<i64>,
        session: &'static str,
        requested_renderer: Option<&'static str>,
    },
    Renderer {
        renderer: &'static str,
        backend: String,
        adapter: String,
        device_type: Option<String>,
        vendor: String,
        driver: String,
        version: String,
        native_decoration: bool,
        width_px: u32,
        height_px: u32,
        scale: f64,
        startup_us: u64,
    },
    Window {
        width_px: u32,
        height_px: u32,
        scale: Option<f64>,
    },
    Frame {
        id: u64,
        at_us: u64,
        begin_qpc: Option<i64>,
        pre_paint_qpc: Option<i64>,
        backend_return_qpc: Option<i64>,
        passes: usize,
        cpu_ui_us: u64,
        backend_us: u64,
        pixels_per_point: f32,
        tab_matches_editor: bool,
        editor_changed: bool,
        cache_hits: usize,
        cache_misses: usize,
        private_bytes: Option<usize>,
        stages: Vec<Work>,
        actions: Vec<Action>,
    },
    Operation {
        at_us: u64,
        #[serde(flatten)]
        work: Work,
    },
    End {
        at_us: u64,
        dropped_records: usize,
        abandoned_inputs: usize,
    },
}

enum Message {
    Record(Record),
    Finish(Record),
}

struct Sink {
    tx: SyncSender<Message>,
    start: Instant,
    dropped: AtomicUsize,
    renderer: Option<eframe::Renderer>,
}

static SINK: OnceLock<Sink> = OnceLock::new();
thread_local! { static TRACE: RefCell<Trace> = RefCell::new(Trace::default()); }

pub(crate) struct Capture {
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl Capture {
    pub(crate) fn start() -> io::Result<Option<Self>> {
        let Some(path) = std::env::var_os("DBEAR_UI_TRACE").filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let (renderer, requested) = match std::env::var("DBEAR_UI_RENDERER").as_deref() {
            Ok("wgpu") => (Some(eframe::Renderer::Wgpu), Some("wgpu")),
            Ok("glow") => (Some(eframe::Renderer::Glow), Some("glow")),
            Ok("auto") | Err(std::env::VarError::NotPresent) => (None, None),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "DBEAR_UI_RENDERER aceita auto, wgpu ou glow.",
                ));
            }
        };
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        let start = Instant::now();
        let (tx, rx) = mpsc::sync_channel(512);
        let worker = thread::Builder::new()
            .name("dbear-ui-trace".into())
            .spawn(move || write_records(file, rx))?;
        assert!(
            SINK.set(Sink {
                tx,
                start,
                dropped: AtomicUsize::new(0),
                renderer,
            })
            .is_ok()
        );
        send(Record::Capture {
            version: option_env!("DBEAR_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            pid: std::process::id(),
            arch: std::env::consts::ARCH,
            debug_assertions: cfg!(debug_assertions),
            qpc_hz: platform::qpc_hz(),
            session: platform::session(),
            requested_renderer: requested,
        });
        Ok(Some(Self {
            worker: Some(worker),
        }))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let Some(sink) = SINK.get() else { return };
        let _ = sink.tx.send(Message::Finish(Record::End {
            at_us: micros(sink.start.elapsed()),
            dropped_records: sink.dropped.load(Ordering::Relaxed),
            abandoned_inputs: TRACE
                .with_borrow(|trace| trace.abandoned_inputs + trace.inputs.len()),
        }));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn write_records(file: File, rx: Receiver<Message>) -> io::Result<()> {
    let mut file = BufWriter::new(file);
    loop {
        let (record, finish) = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Message::Record(record)) => (record, false),
            Ok(Message::Finish(record)) => (record, true),
            Err(RecvTimeoutError::Timeout) => {
                file.flush()?;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return file.flush(),
        };
        serde_json::to_writer(&mut file, &record)?;
        file.write_all(b"\n")?;
        if finish {
            return file.flush();
        }
    }
}

fn send(record: Record) {
    if let Some(sink) = SINK.get()
        && sink.tx.try_send(Message::Record(record)).is_err()
    {
        sink.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn enabled() -> bool {
    SINK.get().is_some()
}

pub(crate) fn requested_renderer() -> Option<eframe::Renderer> {
    SINK.get().and_then(|sink| sink.renderer)
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

pub(crate) struct Timing {
    stage: Stage,
    started: Option<Instant>,
    items: usize,
    bytes: usize,
    operation: bool,
}

impl Timing {
    pub(crate) fn work(&mut self, items: usize, bytes: usize) {
        self.items = items;
        self.bytes = bytes;
    }
}

impl Drop for Timing {
    fn drop(&mut self) {
        let Some(start) = self.started else { return };
        let work = Work {
            stage: self.stage,
            duration_us: micros(start.elapsed()),
            calls: 1,
            items: self.items,
            bytes: self.bytes,
        };
        if self.operation {
            if let Some(sink) = SINK.get() {
                send(Record::Operation {
                    at_us: micros(start.saturating_duration_since(sink.start)),
                    work,
                });
            }
            return;
        }
        TRACE.with_borrow_mut(|trace| {
            if let Some(frame) = &mut trace.building {
                if let Some(total) = frame.stages.iter_mut().find(|w| w.stage == work.stage) {
                    total.duration_us += work.duration_us;
                    total.calls += 1;
                    total.items += work.items;
                    total.bytes += work.bytes;
                } else {
                    frame.stages.push(work);
                }
            }
        });
    }
}

pub(crate) fn measure(stage: Stage) -> Timing {
    Timing {
        stage,
        started: enabled().then(Instant::now),
        items: 0,
        bytes: 0,
        operation: false,
    }
}

/// Records work independently of rendering, including calls on worker threads.
pub(crate) fn operation(stage: Stage) -> Timing {
    Timing {
        operation: true,
        ..measure(stage)
    }
}

pub(crate) fn tab_pressed() {
    record_tab_selection(TabSource::Bar, InputKind::PointerPress);
}

pub(crate) fn tab_selected(source: TabSource) {
    let kind = match source {
        TabSource::Bar | TabSource::Menu => InputKind::PointerRelease,
        TabSource::Shortcut => InputKind::Key,
    };
    record_tab_selection(source, kind);
}

fn record_tab_selection(source: TabSource, kind: InputKind) {
    if !enabled() {
        return;
    }
    TRACE.with_borrow_mut(|trace| {
        // Only the latest selection can be visible when input is batched.
        let before = trace.inputs.len();
        trace.inputs.retain(|input| input.selection.is_none());
        trace.abandoned_inputs += before - trace.inputs.len();
        if let Some(input) = trace.inputs.iter_mut().rfind(|input| input.kind == kind) {
            input.selection = Some((source, Instant::now()));
        }
    });
}

pub(crate) fn tab_painted(chrome_matches_editor: bool) {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            if let Some(frame) = &mut trace.building {
                frame.tab_matches_editor = chrome_matches_editor;
            }
        });
    }
}

pub(crate) fn cache_hit(hit: bool) {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            if let Some(frame) = &mut trace.building {
                frame.cache_hits += usize::from(hit);
                frame.cache_misses += usize::from(!hit);
            }
        });
    }
}

/// Marks a text revision change while drawing. Key events that do not edit
/// text can still produce an egui frame, e.g. changing the selection.
pub(crate) fn editor_changed() {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            if let Some(frame) = &mut trace.building {
                frame.editor_changed = true;
            }
        });
    }
}

pub(crate) fn window_event(event: &WindowEvent) {
    if !enabled() {
        return;
    }
    match event {
        WindowEvent::Resized(size) => send(Record::Window {
            width_px: size.width,
            height_px: size.height,
            scale: None,
        }),
        WindowEvent::ScaleFactorChanged { scale_factor, .. } => send(Record::Window {
            width_px: 0,
            height_px: 0,
            scale: Some(*scale_factor),
        }),
        _ => {}
    }
    TRACE.with_borrow_mut(|trace| {
        let kind = match event {
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                trace.dragging = *state == ElementState::Pressed;
                if trace.dragging {
                    InputKind::PointerPress
                } else {
                    InputKind::PointerRelease
                }
            }
            WindowEvent::CursorMoved { .. } if trace.dragging => InputKind::PointerDrag,
            WindowEvent::Focused(false) => {
                trace.dragging = false;
                return;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed
                && !matches!(
                    event.logical_key,
                    Key::Named(
                        NamedKey::Alt
                            | NamedKey::AltGraph
                            | NamedKey::Control
                            | NamedKey::Shift
                            | NamedKey::Super
                    )
                ) =>
            {
                InputKind::Key
            }
            WindowEvent::Ime(Ime::Commit(_)) => InputKind::ImeCommit,
            _ => return,
        };
        let at = Instant::now();
        let pending = trace.inputs.len();
        trace
            .inputs
            .retain(|input| at.duration_since(input.at) <= Duration::from_secs(3));
        trace.abandoned_inputs += pending - trace.inputs.len();
        if trace.inputs.len() == 128 {
            trace.inputs.remove(0);
            trace.abandoned_inputs += 1;
        }
        trace.inputs.push(Input {
            kind,
            at,
            qpc: platform::qpc(),
            first_frame: trace.next_frame,
            first_begin: None,
            selection: None,
        });
    });
}

pub(crate) fn begin_frame() {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            let started = Instant::now();
            for input in &mut trace.inputs {
                input.first_begin.get_or_insert(started);
            }
            trace.building = Some(Frame {
                started,
                start_qpc: platform::qpc(),
                passes: 0,
                tab_matches_editor: false,
                editor_changed: false,
                cache_hits: 0,
                cache_misses: 0,
                stages: Vec::new(),
            });
        });
    }
}

pub(crate) fn ui_pass() {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            if let Some(frame) = &mut trace.building {
                frame.passes += 1;
                frame.tab_matches_editor = false;
            }
        });
    }
}

pub(crate) fn end_frame(output: &egui::FullOutput) {
    if enabled() {
        TRACE.with_borrow_mut(|trace| {
            let Some(frame) = trace.building.take() else {
                return;
            };
            let id = trace.next_frame;
            trace.next_frame += 1;
            let mut inputs = std::mem::take(&mut trace.inputs);
            // Called after egui reruns discarded passes.
            if !frame.tab_matches_editor {
                trace.inputs = inputs
                    .extract_if(.., |input| input.selection.is_some())
                    .collect();
            }
            trace.output = Some(ReadyFrame {
                id,
                frame,
                ready: Instant::now(),
                ready_qpc: platform::qpc(),
                pixels_per_point: output.pixels_per_point,
                inputs,
            });
        });
    }
}

pub(crate) struct NativeCallback(bool);

pub(crate) fn native_callback() -> NativeCallback {
    NativeCallback(enabled())
}

impl Drop for NativeCallback {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        TRACE.with_borrow_mut(|trace| {
            let Some(ready) = trace.output.take() else {
                return;
            };
            let returned = Instant::now();
            let return_qpc = platform::qpc();
            let actions = ready
                .inputs
                .into_iter()
                .map(|input| Action {
                    kind: input.kind,
                    source: input.selection.map(|(source, _)| source),
                    input_qpc: input.qpc,
                    frames: ready.id - input.first_frame + 1,
                    to_begin_us: micros(
                        input
                            .first_begin
                            .unwrap_or(ready.frame.started)
                            .saturating_duration_since(input.at),
                    ),
                    to_selection_us: input
                        .selection
                        .map(|(_, t)| micros(t.saturating_duration_since(input.at))),
                    to_pre_paint_us: micros(ready.ready.saturating_duration_since(input.at)),
                    to_backend_return_us: micros(returned.saturating_duration_since(input.at)),
                })
                .collect();
            let private_bytes = if trace.next_memory_sample.is_none_or(|due| returned >= due) {
                trace.next_memory_sample = Some(returned + Duration::from_secs(1));
                platform::private_bytes()
            } else {
                None
            };
            let sink = SINK.get().unwrap();
            send(Record::Frame {
                id: ready.id,
                at_us: micros(ready.frame.started.saturating_duration_since(sink.start)),
                begin_qpc: ready.frame.start_qpc,
                pre_paint_qpc: ready.ready_qpc,
                backend_return_qpc: return_qpc,
                passes: ready.frame.passes,
                cpu_ui_us: micros(ready.ready.duration_since(ready.frame.started)),
                backend_us: micros(returned.duration_since(ready.ready)),
                pixels_per_point: ready.pixels_per_point,
                tab_matches_editor: ready.frame.tab_matches_editor,
                editor_changed: ready.frame.editor_changed,
                cache_hits: ready.frame.cache_hits,
                cache_misses: ready.frame.cache_misses,
                private_bytes,
                stages: ready.frame.stages,
                actions,
            });
        });
    }
}

pub(crate) struct RendererInfo {
    pub summary: String,
    pub defer_hover: bool,
}

/// Query the chosen adapter once, while the GL context is current. Keep the
/// same identification available in Help even when trace recording is off.
pub(crate) fn renderer_ready(
    window: &winit::window::Window,
    context: Option<&eframe::CreationContext<'_>>,
) -> Option<RendererInfo> {
    use eframe::glow::{self, HasContext as _};
    let (renderer, backend, adapter, device_type, vendor, driver, version) =
        if let Some(state) = context.and_then(|cc| cc.wgpu_render_state.as_ref()) {
            let info = state.adapter.get_info();
            (
                "wgpu",
                format!("{:?}", info.backend),
                info.name,
                Some(info.device_type),
                format!("{:#06x}", info.vendor),
                info.driver,
                info.driver_info,
            )
        } else if let Some(gl) = context.and_then(|cc| cc.gl.as_ref()) {
            // SAFETY: eframe invokes the app creator with its GL context current.
            let (vendor, renderer, version) = unsafe {
                (
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION),
                )
            };
            (
                "glow",
                "OpenGL".to_owned(),
                renderer,
                None,
                vendor,
                String::new(),
                version,
            )
        } else if context.is_none() {
            (
                "software",
                "GDI".to_owned(),
                "DBear 2D (sem DirectX/OpenGL)".to_owned(),
                Some(eframe::wgpu::DeviceType::Cpu),
                String::new(),
                String::new(),
                String::new(),
            )
        } else {
            return None;
        };
    let info = RendererInfo::new(platform::session(), &backend, &adapter, device_type);
    if enabled() {
        let size = window.inner_size();
        let startup_us = SINK.get().map_or(0, |sink| micros(sink.start.elapsed()));
        send(Record::Renderer {
            renderer,
            backend,
            adapter,
            device_type: device_type.map(|kind| format!("{kind:?}")),
            vendor,
            driver,
            version,
            native_decoration: window.is_decorated(),
            width_px: size.width,
            height_px: size.height,
            scale: window.scale_factor(),
            startup_us,
        });
    }
    Some(info)
}

impl RendererInfo {
    fn new(
        session: &str,
        backend: &str,
        adapter: &str,
        device: Option<eframe::wgpu::DeviceType>,
    ) -> Self {
        use eframe::wgpu::DeviceType;
        let defer_hover = session == "rdp" || device == Some(DeviceType::Cpu);
        let session = match session {
            "rdp" => "Sessão remota (RDP) · ",
            "console" => "Sessão local · ",
            _ => "",
        };
        // OpenGL reports a name but no reliable hardware/software classification.
        let kind = match device {
            Some(DeviceType::Cpu) => " · CPU (software)",
            Some(DeviceType::IntegratedGpu) => " · GPU integrada",
            Some(DeviceType::DiscreteGpu) => " · GPU dedicada",
            Some(DeviceType::VirtualGpu) => " · GPU virtual",
            _ => "",
        };
        Self {
            summary: format!("{session}{backend}{kind}\n{adapter}"),
            defer_hover,
        }
    }
}

#[cfg(test)]
#[test]
fn defer_only_remote_or_software_hover_and_report_the_actual_adapter() {
    use eframe::wgpu::DeviceType;
    let cpu = RendererInfo::new(
        "console",
        "Dx12",
        "Microsoft Basic Render Driver",
        Some(DeviceType::Cpu),
    );
    assert!(cpu.defer_hover);
    assert!(cpu.summary.contains("CPU (software)"));
    assert!(cpu.summary.contains("Microsoft Basic Render Driver"));
    let gl = RendererInfo::new("console", "OpenGL", "Intel", None);
    assert!(!gl.defer_hover);
    assert!(!gl.summary.contains("GPU"));
    for kind in [None, Some(DeviceType::DiscreteGpu)] {
        let remote = RendererInfo::new("rdp", "OpenGL", "Adaptador", kind);
        assert!(remote.defer_hover);
        assert!(remote.summary.contains("RDP"));
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod platform {
    use windows_sys::Win32::System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        RemoteDesktop::{
            WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientProtocolType, WTSFreeMemory,
            WTSQuerySessionInformationW,
        },
        Threading::GetCurrentProcess,
    };

    pub(super) fn qpc() -> Option<i64> {
        let mut value = 0;
        // SAFETY: The API writes one i64 to this pointer.
        (unsafe { QueryPerformanceCounter(&mut value) } != 0).then_some(value)
    }

    pub(super) fn qpc_hz() -> Option<i64> {
        let mut value = 0;
        // SAFETY: The API writes one i64 to this pointer.
        (unsafe { QueryPerformanceFrequency(&mut value) } != 0).then_some(value)
    }

    pub(super) fn private_bytes() -> Option<usize> {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: The counter layout is determined by the supplied EX size.
        let ok = unsafe {
            GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), counters.cb)
        };
        (ok != 0).then_some(counters.PrivateUsage)
    }

    pub(super) fn session() -> &'static str {
        let mut buffer = std::ptr::null_mut();
        let mut bytes = 0;
        // SAFETY: Query returns a Windows-owned buffer. The protocol is a USHORT,
        // and the successful allocation is released using WTSFreeMemory.
        unsafe {
            if WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSClientProtocolType,
                &mut buffer,
                &mut bytes,
            ) == 0
                || buffer.is_null()
            {
                return "unknown";
            }
            let protocol = (bytes >= 2).then(|| buffer.read_unaligned());
            WTSFreeMemory(buffer.cast());
            match protocol {
                Some(0) => "console",
                Some(2) => "rdp",
                Some(_) => "other",
                None => "unknown",
            }
        }
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
mod platform {
    pub(super) fn qpc() -> Option<i64> {
        None
    }
    pub(super) fn qpc_hz() -> Option<i64> {
        None
    }
    pub(super) fn private_bytes() -> Option<usize> {
        None
    }
    pub(super) fn session() -> &'static str {
        "unknown"
    }
}
