//! Application state: settings, the running session, input hook and device status, plus the
//! snapshot the UI renders. Every change emits a fresh `snapshot` event.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use input_tester_capture::{Blocking, InputEvent, InputHook};
use input_tester_core::{
    KeyCode, LedMapping, Rgb, Session, Settings,
    combo::{ComboDetector, ExitCombos},
    keys,
    settings::{Capture, ExitAction},
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    devices::{DeviceView, Devices},
    lighting::{self, Command, DeviceStatus, Report},
};
use input_tester_capture::devices::{DeviceEvent, DeviceMonitor};
use input_tester_core::device::{DeviceId, DeviceKind};

const RESTORE_TIMEOUT: Duration = Duration::from_secs(3);
/// Frame interval while keys fade (~30 fps; also caps the `OpenRGB` update rate).
const FADE_FRAME: Duration = Duration::from_millis(33);
/// How long device input is batched before the UI is updated (~60 fps).
const EMIT_BATCH: Duration = Duration::from_millis(16);
/// When to put the keyboard hook back in front after the window gains focus.
const REINSTALL_DELAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(250),
    Duration::from_millis(1000),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Setup,
    Testing,
}

struct Inner {
    settings: Settings,
    phase: Phase,
    device: DeviceStatus,
    led_names: Vec<String>,
    /// Device colours as last read from `OpenRGB` (shown while not testing).
    live_colors: Vec<Rgb>,
    session: Session,
    hook: Option<InputHook>,
    input_error: Option<String>,
    /// Bumped on every test start and end; a failsafe timer only acts on its own test.
    test_id: u64,
    /// Exit-combo detection for window key events (the hook has its own).
    web_combo: ComboDetector,
    devices: Devices,
    /// Kept alive for its side effect: dropping it stops device discovery.
    monitor: Option<DeviceMonitor>,
    /// The device list also shows hidden devices (so they can be unhidden). Not persisted.
    show_hidden: bool,
}

pub struct App {
    inner: Mutex<Inner>,
    lighting: UnboundedSender<Command>,
    handle: AppHandle,
    settings_path: PathBuf,
    /// Weak self-reference, for tasks spawned from `&self` methods.
    me: Weak<Self>,
    /// A fade animation task is running.
    animating: AtomicBool,
    /// A batched snapshot emit is scheduled (device input can arrive at 1000 Hz).
    emit_pending: AtomicBool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyView {
    code: KeyCode,
    name: &'static str,
    rect: [f32; 4],
    led: Option<usize>,
    testable: bool,
    color: Rgb,
    held: bool,
    tested: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    phase: Phase,
    settings: Settings,
    device: DeviceStatus,
    input_backend: &'static str,
    input_error: Option<String>,
    layout: input_tester_core::Layout,
    keys: Vec<KeyView>,
    unmapped: Vec<String>,
    done: usize,
    total: usize,
    complete: bool,
    devices: Vec<DeviceView>,
    selected: DeviceId,
    selected_kind: DeviceKind,
    hidden_count: usize,
    show_hidden: bool,
}

impl App {
    pub fn new(handle: AppHandle, settings_path: PathBuf, settings: Settings) -> Arc<Self> {
        let app = Arc::new_cyclic(|me: &Weak<Self>| {
            let weak = me.clone();
            let lighting = lighting::spawn(move |report| {
                if let Some(app) = weak.upgrade() {
                    app.on_report(report);
                }
            });
            let mapping = LedMapping::resolve_with(&[], settings.layout, settings.media_keys);
            let session = Session::new(mapping, Vec::new());
            Self {
                inner: Mutex::new(Inner {
                    phase: Phase::Setup,
                    device: DeviceStatus::Disabled,
                    led_names: Vec::new(),
                    live_colors: Vec::new(),
                    session,
                    hook: None,
                    input_error: None,
                    test_id: 0,
                    web_combo: ComboDetector::new(),
                    devices: Devices::new(&settings.hidden_devices),
                    monitor: None,
                    show_hidden: false,
                    settings,
                }),
                lighting,
                handle,
                settings_path,
                me: me.clone(),
                animating: AtomicBool::new(false),
                emit_pending: AtomicBool::new(false),
            }
        });
        {
            let mut inner = app.lock();
            app.apply_capture(&mut inner);
            app.connect_lighting(&inner.settings);
            inner.monitor = Some(app.start_monitor());
        }
        app.emit();
        app
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, cmd: Command) {
        if self.lighting.send(cmd).is_err() {
            tracing::error!("lighting worker has stopped");
        }
    }

    fn connect_lighting(&self, settings: &Settings) {
        let l = &settings.lighting;
        if l.enabled {
            self.send(Command::Connect {
                host: l.host.clone(),
                port: l.port,
                device: l.device.clone(),
            });
        } else {
            self.send(Command::Disconnect);
        }
    }

    /// Installs or removes the OS hook to match the capture setting.
    fn apply_capture(self: &Arc<Self>, inner: &mut Inner) {
        inner.input_error = None;
        if inner.settings.input.capture != Capture::Hook {
            inner.hook = None;
            return;
        }
        if inner.hook.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match InputHook::start(tx, ExitCombos::from(&inner.settings.exit)) {
            Ok(hook) => {
                inner.hook = Some(hook);
                let weak = Arc::downgrade(self);
                std::thread::spawn(move || {
                    for event in rx {
                        let Some(app) = weak.upgrade() else { break };
                        app.on_input(event);
                    }
                });
            }
            Err(e) => {
                tracing::warn!("input hook unavailable, using window events: {e}");
                inner.input_error = Some(e.to_string());
            }
        }
    }

    fn start_monitor(&self) -> DeviceMonitor {
        let (tx, rx) = mpsc::channel();
        let monitor = DeviceMonitor::start(&tx);
        let weak = self.me.clone();
        std::thread::spawn(move || {
            for event in rx {
                let Some(app) = weak.upgrade() else { break };
                app.on_device(event);
            }
        });
        monitor
    }

    fn on_device(&self, event: DeviceEvent) {
        let mut inner = self.lock();
        if !inner.devices.apply(event) {
            return;
        }
        // A fully tested device frees the machine; the result stays until "End test".
        if inner.phase == Phase::Testing
            && let Some((done, total)) = inner.devices.selected_progress()
            && total > 0
            && done == total
            && let Some(hook) = &inner.hook
        {
            hook.disarm();
        }
        drop(inner);
        self.emit_soon();
    }

    /// The window gained focus: its web view may now have a keyboard hook in front of ours,
    /// so reinstall ours on top — now and again shortly after, in case the web view installs
    /// its hook a little later.
    pub fn on_focus(&self) {
        let weak = self.me.clone();
        tauri::async_runtime::spawn(async move {
            for delay in REINSTALL_DELAYS {
                tokio::time::sleep(delay).await;
                let Some(app) = weak.upgrade() else { return };
                if let Some(hook) = &app.lock().hook {
                    hook.reinstall();
                }
            }
        });
    }

    /// Selects the device to show and test (setup screen only).
    pub fn select_device(&self, id: &str) {
        {
            let mut inner = self.lock();
            if inner.phase == Phase::Testing || !inner.devices.select(id) {
                return;
            }
        }
        self.emit();
    }

    /// Emits a snapshot within one frame, batching bursts of device input into one.
    fn emit_soon(&self) {
        if self.emit_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = self.me.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(EMIT_BATCH).await;
            if let Some(app) = weak.upgrade() {
                app.emit_pending.store(false, Ordering::SeqCst);
                app.emit();
            }
        });
    }

    fn rebuild_session(inner: &mut Inner) {
        let s = &inner.settings;
        let mapping = LedMapping::resolve_with(&inner.led_names, s.layout, s.media_keys);
        inner.session = Session::new(mapping, inner.led_names.clone());
    }

    fn on_report(&self, report: Report) {
        {
            let mut inner = self.lock();
            match report {
                Report::Status(status) => inner.device = status,
                Report::Names(names) => inner.devices.set_names(names),
                Report::Device { led_names, colors } => {
                    if led_names != inner.led_names && inner.phase == Phase::Testing {
                        // Rebuilding would wipe the progress of the running test.
                        tracing::warn!("device layout changed mid-test; keeping the current map");
                    } else if led_names != inner.led_names {
                        inner.led_names = led_names;
                        Self::rebuild_session(&mut inner);
                    }
                    inner.live_colors = colors;
                }
            }
        }
        self.emit();
    }

    fn on_input(&self, event: InputEvent) {
        tracing::debug!(?event, "input");
        match event {
            InputEvent::Key { code, down } => self.on_key(code, down),
            InputEvent::Failsafe => {
                tracing::warn!("failsafe timeout reached; ending the test");
                self.stop_test();
            }
            InputEvent::Exit => {
                tracing::info!("exit combo pressed");
                let action = {
                    let inner = self.lock();
                    (inner.phase == Phase::Testing).then_some(inner.settings.exit.action)
                };
                match action {
                    Some(ExitAction::StopTest) => self.stop_test(),
                    Some(ExitAction::Quit) => self.quit(),
                    None => {}
                }
            }
        }
    }

    fn on_key(&self, code: KeyCode, down: bool) {
        {
            let mut inner = self.lock();
            let now = Instant::now();
            if !inner.session.on_key(code, down, now) {
                return;
            }
            if inner.phase == Phase::Testing && inner.device_connected() {
                self.send(Command::Apply(
                    inner.session.led_colors(&inner.settings.lighting, now),
                ));
            }
            if !down && inner.session.is_fading(&inner.settings.lighting, now) {
                self.animate();
            }
            // Every key worked: free the machine; the result stays on screen until "End test".
            if inner.phase == Phase::Testing
                && inner.session.is_complete()
                && let Some(hook) = &inner.hook
            {
                hook.disarm();
            }
        }
        self.emit();
    }

    /// Pushes fade frames to the device and UI until no key is fading. One task at a time.
    fn animate(&self) {
        if self.animating.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = self.me.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(FADE_FRAME).await;
                let Some(app) = weak.upgrade() else { return };
                let fading = app.fade_frame();
                app.emit();
                if !fading {
                    app.animating.store(false, Ordering::SeqCst);
                    // A key released between the check and the store would get no frames.
                    if !app.fade_frame() || app.animating.swap(true, Ordering::SeqCst) {
                        return;
                    }
                }
            }
        });
    }

    /// Sends one fade frame to the device; returns whether keys are still fading.
    fn fade_frame(&self) -> bool {
        let inner = self.lock();
        let now = Instant::now();
        let lighting = &inner.settings.lighting;
        if inner.phase == Phase::Testing && inner.device_connected() {
            self.send(Command::Apply(inner.session.led_colors(lighting, now)));
        }
        inner.session.is_fading(lighting, now)
    }

    /// Key event from the window itself (used when no OS hook is active).
    pub fn web_key(&self, code: &str, down: bool) {
        let Some(key) = keys::by_code(code) else {
            return;
        };
        let exit = {
            let mut inner = self.lock();
            if inner.hook.is_some() {
                return; // The hook already reports every key; avoid double counting.
            }
            let combos = ExitCombos::from(&inner.settings.exit);
            inner.phase == Phase::Testing && inner.web_combo.on_key(Some(key.code), down, combos)
        };
        self.on_key(key.code, down);
        if exit {
            self.on_input(InputEvent::Exit);
        }
    }

    pub fn start_test(self: &Arc<Self>) {
        let s = {
            let mut inner = self.lock();
            if inner.phase == Phase::Testing {
                return;
            }
            if matches!(inner.device, DeviceStatus::Connecting) {
                // Begin would be skipped and the arriving device map would wipe progress.
                tracing::info!("start ignored: OpenRGB is still connecting");
                return;
            }
            inner.phase = Phase::Testing;
            inner.test_id += 1;
            inner.session.reset();
            inner.web_combo.reset();
            inner.devices.reset_selected();
            inner.settings.clone()
        };
        // Window first, without the app lock (these are Win32 calls), and before arming:
        // Windows' focus workaround injects an Alt press that an armed hook would count.
        self.set_window_mode(&s, true);
        self.on_focus();
        {
            let inner = self.lock();
            let failsafe = Duration::from_secs(u64::from(s.input.failsafe_seconds));
            // Testing a mouse needs its input: a swallowed click never reaches Raw Input.
            let testing_mouse = inner.devices.selected().info.kind == DeviceKind::Mouse;
            if let Some(hook) = &inner.hook {
                let blocking = Blocking {
                    keyboard: s.input.block_keyboard,
                    mouse: s.input.block_mouse && !testing_mouse,
                    focus_passthrough: s.input.focus_passthrough,
                };
                hook.arm(blocking, failsafe);
            }
            if inner.device_connected() {
                self.send(Command::Begin);
                self.send(Command::Apply(
                    inner.session.led_colors(&s.lighting, Instant::now()),
                ));
            }
            // The backend enforces the failsafe on input events; this timer also ends the test
            // (window, lighting) when no input arrives at all.
            let (weak, id) = (Arc::downgrade(self), inner.test_id);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(failsafe).await;
                if let Some(app) = weak.upgrade()
                    && app.lock().test_id == id
                {
                    tracing::warn!("failsafe timer fired; ending the test");
                    app.stop_test();
                }
            });
        }
        self.emit();
    }

    pub fn stop_test(&self) {
        self.end_test(None);
        self.emit();
    }

    fn end_test(&self, done: Option<mpsc::Sender<()>>) {
        let s = {
            let mut inner = self.lock();
            if inner.phase != Phase::Testing {
                return;
            }
            inner.phase = Phase::Setup;
            inner.test_id += 1; // cancels this test's failsafe timer
            if let Some(hook) = &inner.hook {
                hook.disarm();
            }
            inner.settings.clone()
        };
        self.send(Command::End {
            restore: s.lighting.restore_on_exit,
            done,
        });
        self.set_window_mode(&s, false);
    }

    pub fn reset_test(&self) {
        let mut inner = self.lock();
        inner.session.reset();
        inner.devices.reset_selected();
        if inner.phase == Phase::Testing && inner.device_connected() {
            self.send(Command::Apply(
                inner
                    .session
                    .led_colors(&inner.settings.lighting, Instant::now()),
            ));
        }
        drop(inner);
        self.emit();
    }

    /// Ends any test (waiting briefly for the lighting restore), then exits.
    pub fn quit(&self) {
        let (tx, rx) = mpsc::channel();
        self.end_test(Some(tx));
        // No reply within the timeout (or no test running) still exits.
        let _ = rx.recv_timeout(RESTORE_TIMEOUT);
        self.handle.exit(0);
    }

    pub fn reconnect(&self) {
        self.connect_lighting(&self.lock().settings);
    }

    fn write_settings(&self, settings: &Settings) -> Result<()> {
        let json = serde_json::to_string_pretty(settings).context("serializing settings")?;
        if let Some(dir) = self.settings_path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&self.settings_path, json)
            .with_context(|| format!("writing {}", self.settings_path.display()))
    }

    /// Hides a device from the list (or shows it again) and remembers that in the settings.
    pub fn set_device_hidden(&self, id: &str, hidden: bool) -> Result<()> {
        let settings = {
            let mut inner = self.lock();
            let list = &mut inner.settings.hidden_devices;
            list.retain(|h| h != id);
            if hidden {
                list.push(id.to_owned());
            }
            inner.settings = std::mem::take(&mut inner.settings).sanitized();
            let s = inner.settings.clone();
            inner.devices.set_hidden(&s.hidden_devices);
            s
        };
        self.write_settings(&settings)?;
        self.emit();
        Ok(())
    }

    /// Shows or stops showing hidden devices in the list.
    pub fn show_hidden(&self, show: bool) {
        self.lock().show_hidden = show;
        self.emit();
    }

    /// Saves and applies settings; returns the resulting snapshot so the form can show the
    /// sanitized values.
    pub fn save_settings(self: &Arc<Self>, settings: Settings) -> Result<Snapshot> {
        let settings = settings.sanitized();
        if self.lock().phase == Phase::Testing {
            bail!("Settings cannot change while a test is running.");
        }
        self.write_settings(&settings)?;
        {
            let mut inner = self.lock();
            inner.devices.set_hidden(&settings.hidden_devices);
            let old = std::mem::replace(&mut inner.settings, settings.clone());
            if (old.layout, old.media_keys) != (settings.layout, settings.media_keys) {
                Self::rebuild_session(&mut inner);
            }
            if old.input.capture != settings.input.capture {
                self.apply_capture(&mut inner);
            }
            if let Some(hook) = &inner.hook {
                hook.set_combos(ExitCombos::from(&settings.exit));
            }
            let l = (&old.lighting, &settings.lighting);
            if (l.0.enabled, &l.0.host, l.0.port, &l.0.device)
                != (l.1.enabled, &l.1.host, l.1.port, &l.1.device)
            {
                self.connect_lighting(&settings);
            }
        }
        self.emit();
        Ok(self.snapshot())
    }

    fn set_window_mode(&self, s: &Settings, testing: bool) {
        let Some(window) = self.handle.get_webview_window("main") else {
            return;
        };
        let w = &s.window;
        let results = [
            window.set_fullscreen(testing && w.fullscreen),
            window.set_always_on_top(testing && w.always_on_top),
            window.set_cursor_visible(!(testing && w.hide_cursor)),
            if testing { window.set_focus() } else { Ok(()) },
        ];
        for e in results.into_iter().filter_map(Result::err) {
            tracing::warn!("window change failed: {e}");
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        let now = Instant::now();
        let s = &inner.session;
        let lighting = &inner.settings.lighting;
        let live = inner.phase == Phase::Setup && !inner.live_colors.is_empty();
        let keys = s
            .mapping()
            .keys
            .iter()
            .map(|k| KeyView {
                code: k.code,
                name: k.name,
                rect: k.rect,
                led: k.led,
                testable: k.testable,
                color: match k.led.and_then(|i| inner.live_colors.get(i)) {
                    Some(c) if live => *c,
                    _ => s.key_color(k.code, lighting, now),
                },
                held: s.held().contains(&k.code),
                tested: s.tested().contains(&k.code),
            })
            .collect();
        // Progress is the selected device's: the key session for keyboards, controls otherwise.
        let (done, total) = inner
            .devices
            .selected_progress()
            .unwrap_or_else(|| s.progress());
        let selected = inner.devices.selected();
        Snapshot {
            phase: inner.phase,
            settings: inner.settings.clone(),
            device: inner.device.clone(),
            input_backend: if inner.hook.is_some() {
                InputHook::BACKEND
            } else {
                "webview"
            },
            input_error: inner.input_error.clone(),
            layout: s.mapping().layout,
            keys,
            unmapped: s.mapping().unmapped.clone(),
            done,
            total,
            complete: total > 0 && done == total,
            devices: inner.devices.views(inner.show_hidden),
            selected: selected.info.id.clone(),
            selected_kind: selected.info.kind,
            hidden_count: inner.devices.hidden_count(),
            show_hidden: inner.show_hidden,
        }
    }

    fn emit(&self) {
        let snapshot = self.snapshot();
        tracing::debug!(phase = ?snapshot.phase, done = snapshot.done, "emit snapshot");
        if let Err(e) = self.handle.emit("snapshot", snapshot) {
            tracing::warn!("emitting snapshot failed: {e}");
        }
    }
}

impl Inner {
    fn device_connected(&self) -> bool {
        matches!(self.device, DeviceStatus::Connected { .. })
    }
}
