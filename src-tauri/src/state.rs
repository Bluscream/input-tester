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
    combo::{Combo, ComboDetector, ExitCombos},
    keys,
    settings::{Capture, ExitAction, LightingSettings, ReleaseMode},
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    devices::{DeviceView, Devices},
    lighting::{self, Command, DeviceStatus, Report},
    run::{Run, RunView},
};
use input_tester_capture::devices::{DeviceEvent, DeviceMonitor};
use input_tester_core::device::{DeviceId, DeviceKind};
use input_tester_core::minesweeper::{Game, GameView};

// Minesweeper's app side; a child module so it can use the private state.
#[path = "game.rs"]
mod game;

/// How long quitting waits for the lighting worker: its own overall bound plus a margin.
const RESTORE_TIMEOUT: Duration =
    crate::lighting::END_BUDGET.saturating_add(Duration::from_millis(500));
/// Frame interval while keys fade (~30 fps; also caps the `OpenRGB` update rate).
const FADE_FRAME: Duration = Duration::from_millis(33);
/// LED colour of keys outside the minefield while the game is on.
const GAME_OFF: Rgb = Rgb::new(2, 2, 4);
/// How long a fully tested device stays on screen before the run moves to the next one.
const ADVANCE_DELAY: Duration = Duration::from_millis(900);
/// How long device input is batched before the UI is updated (~60 fps).
const EMIT_BATCH: Duration = Duration::from_millis(16);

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
    /// The user's keyboard lock (header toggle). Not persisted: always off at start.
    locked: bool,
    /// The current (or last finished) guided run over all devices.
    run: Option<Run>,
    /// The Minesweeper easter egg, while it is being played (setup screen only).
    game: Option<Game>,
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
    /// Quitting has started (a second request exits at once).
    quitting: AtomicBool,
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
    /// What the Minesweeper game shows on this key (number, flag, mine), while it runs.
    game_label: Option<String>,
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
    /// The user's keyboard lock is on.
    locked: bool,
    run: Option<RunView>,
    game: Option<GameView>,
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
                    session,
                    hook: None,
                    input_error: None,
                    test_id: 0,
                    web_combo: ComboDetector::new(),
                    devices: Devices::new(&settings.hidden_devices),
                    monitor: None,
                    show_hidden: false,
                    locked: false,
                    run: None,
                    game: None,
                    settings,
                }),
                lighting,
                handle,
                settings_path,
                me: me.clone(),
                animating: AtomicBool::new(false),
                quitting: AtomicBool::new(false),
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
            // Dropping the hook releases everything; the lock cannot exist without it.
            inner.hook = None;
            inner.locked = false;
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
                        // A panic must not end input handling for good (keys would go
                        // unanswered, and a test would keep input blocked until the
                        // failsafe). Log it, end any test or game, and keep listening.
                        let handled =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                app.on_input(event);
                            }));
                        if handled.is_err() {
                            tracing::error!("input handler panicked; releasing input");
                            app.release_all();
                        }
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
        if inner.phase == Phase::Testing
            && let Some((done, total)) = inner.devices.selected_progress()
            && total > 0
            && done == total
        {
            self.schedule_advance(&mut inner);
        }
        drop(inner);
        self.emit_soon();
    }

    /// The selected device's `(tested, total)`: key session for keyboards, controls otherwise.
    fn current_progress(inner: &Inner) -> (usize, usize) {
        inner
            .devices
            .selected_progress()
            .unwrap_or_else(|| inner.session.progress())
    }

    /// What to block while testing the selected device: a mouse under test needs its input,
    /// because a swallowed click never reaches Raw Input.
    fn blocking_for(inner: &Inner) -> Blocking {
        let s = &inner.settings.input;
        let testing_mouse = inner.devices.selected().info.kind == DeviceKind::Mouse;
        Blocking {
            keyboard: s.block_keyboard,
            mouse: s.block_mouse && !testing_mouse,
            focus_passthrough: s.focus_passthrough,
        }
    }

    /// The colours in effect: during a Full Test the configured ones; otherwise pressed keys
    /// light up in the held colour and fade back to the background (a live preview).
    fn lighting(inner: &Inner) -> LightingSettings {
        let mut l = inner.settings.lighting.clone();
        if inner.phase == Phase::Setup {
            l.release = ReleaseMode::Fade;
            l.idle = l.background;
        }
        l
    }

    /// Sends the current colours to the keyboard (the app drives it while open).
    fn push_lighting(&self, inner: &Inner, now: Instant) {
        if !inner.device_connected() {
            return;
        }
        let mut colors = inner.session.led_colors(&Self::lighting(inner), now);
        if let Some(game) = &inner.game {
            // The game owns every key LED: the minefield in its colours, the rest dark.
            for key in &inner.session.mapping().keys {
                if let Some(slot) = key.led.and_then(|i| colors.get_mut(i)) {
                    *slot = game.color(key.code, now).unwrap_or(GAME_OFF);
                }
            }
        }
        self.send(Command::Apply(colors));
    }

    /// Makes `id` the device under test with fresh progress.
    fn begin_device(&self, inner: &mut Inner, id: &DeviceId) {
        inner.devices.select(&id.0);
        inner.session.reset();
        inner.devices.reset_selected();
        self.push_lighting(inner, Instant::now());
        if let Some(hook) = &inner.hook {
            hook.update_blocking(Self::blocking_for(inner));
        }
    }

    /// The device under test is complete: move on after a short pause, so the result is seen.
    fn schedule_advance(&self, inner: &mut Inner) {
        let Some(run) = inner.run.as_mut() else {
            return;
        };
        if !run.begin_advance() {
            return;
        }
        // Also pin the device: a Skip or Reset during the delay must not make this advance
        // apply to the next device.
        let device = run.current().cloned();
        let (weak, id) = (self.me.clone(), inner.test_id);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(ADVANCE_DELAY).await;
            let Some(app) = weak.upgrade() else { return };
            let still = {
                let inner = app.lock();
                inner.test_id == id && inner.run.as_ref().and_then(Run::current) == device.as_ref()
            };
            if still {
                app.advance(false);
            }
        });
    }

    /// Records the device under test and starts the next one; ends the test after the last.
    fn advance(&self, skipped: bool) {
        let finished = {
            let mut inner = self.lock();
            if inner.phase != Phase::Testing {
                return;
            }
            let (done, total) = Self::current_progress(&inner);
            let next = inner
                .run
                .as_mut()
                .and_then(|run| run.finish_current(done, total, skipped).cloned());
            match next {
                Some(id) => {
                    tracing::info!(device = %id.0, skipped, "run: next device");
                    self.begin_device(&mut inner, &id);
                    false
                }
                None => true,
            }
        };
        if finished {
            tracing::info!("run finished");
            self.end_test();
        }
        self.emit();
    }

    /// Skips the device under test (counted as skipped in the results).
    pub fn skip_device(&self) {
        self.advance(true);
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
                Report::Status(status) => {
                    let connected = matches!(status, DeviceStatus::Connected { .. });
                    inner.device = status;
                    // After a (re)connect the keyboard shows stale colours until told.
                    if connected {
                        self.push_lighting(&inner, Instant::now());
                    }
                }
                Report::Names(names) => inner.devices.set_names(names),
                Report::Device { led_names } => {
                    if led_names != inner.led_names && inner.phase == Phase::Testing {
                        // Rebuilding would wipe the progress of the running test.
                        tracing::warn!("device layout changed mid-test; keeping the current map");
                    } else if led_names != inner.led_names {
                        inner.led_names = led_names;
                        Self::rebuild_session(&mut inner);
                    }
                    self.push_lighting(&inner, Instant::now());
                }
            }
        }
        self.emit();
    }

    fn on_input(&self, event: InputEvent) {
        tracing::debug!(?event, "input");
        match event {
            InputEvent::Key { code, down, source } => {
                let counts =
                    source.is_none_or(|id| self.lock().devices.key_counts_for_selected(&id));
                if counts {
                    self.on_key(code, down);
                }
            }
            InputEvent::Failsafe => {
                tracing::warn!("failsafe timeout reached; releasing input");
                self.release_all();
            }
            InputEvent::Skip => {
                tracing::info!("Alt+S: skip device");
                self.skip_device();
            }
            InputEvent::Reset => {
                tracing::info!("Alt+R: reset device progress");
                self.reset_test();
            }
            InputEvent::Exit => {
                tracing::info!("exit combo pressed");
                let action = {
                    let mut inner = self.lock();
                    // An exit combo is the escape hatch: it always releases the keyboard lock
                    // (the input layer already disarmed).
                    inner.locked = false;
                    (inner.phase == Phase::Testing).then_some(inner.settings.exit.action)
                };
                match action {
                    Some(ExitAction::StopTest) => self.stop_test(),
                    Some(ExitAction::Quit) => self.quit(),
                    // Outside a test, an exit combo ends the game (if one is running).
                    None => self.stop_game(),
                }
            }
        }
    }

    fn on_key(&self, code: KeyCode, down: bool) {
        {
            let mut inner = self.lock();
            let now = Instant::now();
            let changed = inner.session.on_key(code, down, now);
            // The game sees the press after the session, so Shift is already known as held.
            let played =
                changed && inner.phase == Phase::Setup && Self::game_key(&mut inner, code, down);
            if !changed {
                return;
            }
            self.push_lighting(&inner, now);
            if played || (!down && inner.session.is_fading(&Self::lighting(&inner), now)) {
                self.animate();
            }
            let keyboard = inner.devices.selected().info.kind == DeviceKind::Keyboard;
            if inner.phase == Phase::Testing && keyboard && inner.session.is_complete() {
                self.schedule_advance(&mut inner);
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
        self.push_lighting(&inner, now);
        inner.session.is_fading(&Self::lighting(&inner), now)
            || inner.game.as_ref().is_some_and(|g| g.is_animating(now))
    }

    /// Key event from the window itself (used when no OS hook is active).
    pub fn web_key(&self, code: &str, down: bool) {
        let Some(key) = keys::by_code(code) else {
            return;
        };
        let combo = {
            let mut inner = self.lock();
            // Outside a test the hook reports every key. During a test the window's own events
            // also count, as a safety net: should the hook ever go deaf while the window is in
            // front, keys still register and the exit combos still work. Duplicates are
            // harmless (a held or tested key does not count twice; a second Exit is ignored).
            if inner.hook.is_some() && inner.phase != Phase::Testing {
                return;
            }
            let combos = ExitCombos::from(&inner.settings.exit);
            if inner.phase == Phase::Testing {
                inner.web_combo.on_key(Some(key.code), down, combos)
            } else {
                None
            }
        };
        self.on_key(key.code, down);
        match combo {
            Some(Combo::Exit) => self.on_input(InputEvent::Exit),
            Some(Combo::Skip) => self.on_input(InputEvent::Skip),
            Some(Combo::Reset) => self.on_input(InputEvent::Reset),
            None => {}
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
            inner.game = None; // a test needs the keyboard back
            inner.test_id += 1;
            // A run goes through every listed device in order, starting with the first.
            let run = Run::new(inner.devices.run_queue());
            if let Some(first) = run.current().cloned() {
                inner.devices.select(&first.0);
            }
            inner.run = Some(run);
            inner.session.reset();
            inner.web_combo.reset();
            inner.devices.reset_selected();
            inner.settings.clone()
        };
        // Window first, without the app lock (these are Win32 calls), and before arming:
        // Windows' focus workaround injects an Alt press that an armed hook would count.
        self.set_window_mode(&s, true);
        {
            let inner = self.lock();
            let failsafe = Duration::from_secs(u64::from(s.input.failsafe_seconds));
            if let Some(hook) = &inner.hook {
                hook.arm(Self::blocking_for(&inner), failsafe);
            }
            self.push_lighting(&inner, Instant::now());
            // The backend enforces the failsafe on input events; this timer also ends the test
            // (window, lighting) when no input arrives at all.
            let (weak, id) = (Arc::downgrade(self), inner.test_id);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(failsafe).await;
                if let Some(app) = weak.upgrade()
                    && app.lock().test_id == id
                {
                    tracing::warn!("failsafe timer fired; releasing input");
                    app.release_all();
                }
            });
        }
        self.emit();
    }

    /// The user's keyboard lock (header toggle): other apps get no keys while it is on; the
    /// app's own window still does, and the hook sees every key. Never in a test (the test
    /// arms its own blocking and gives the lock back afterwards).
    pub fn toggle_lock(&self) {
        {
            let mut inner = self.lock();
            // Without the system hook (window-only capture, or it failed) nothing can be
            // blocked; showing a lock would be a lie.
            if inner.phase == Phase::Testing || inner.hook.is_none() {
                return;
            }
            inner.locked = !inner.locked;
            if inner.locked {
                Self::arm_lock(&inner);
            } else if let Some(hook) = &inner.hook {
                hook.disarm();
            }
            tracing::info!(locked = inner.locked, "keyboard lock toggled");
        }
        self.emit();
    }

    /// Blocks the keyboard for other apps, always with the failsafe (≤ 600 s): the input layer
    /// releases it on time whatever happens, and an exit combo releases it at once.
    fn arm_lock(inner: &Inner) {
        let Some(hook) = &inner.hook else { return };
        let failsafe = Duration::from_secs(u64::from(inner.settings.input.failsafe_seconds));
        hook.arm(
            Blocking {
                keyboard: true,
                mouse: false,
                focus_passthrough: true,
            },
            failsafe,
        );
    }

    pub fn stop_test(&self) {
        self.end_test();
        self.emit();
    }

    /// The one path for "give everything back" (failsafe, its timer, a panic): the lock is
    /// cleared first, so ending a test does not re-arm it, then the test and game end.
    fn release_all(&self) {
        {
            let mut inner = self.lock();
            inner.locked = false;
            if let Some(hook) = &inner.hook {
                hook.disarm();
            }
        }
        self.stop_test();
        self.stop_game();
        self.emit();
    }

    /// Back to the setup screen; the keyboard returns to the live preview (the app keeps
    /// driving the lighting until it closes).
    fn end_test(&self) {
        let s = {
            let mut inner = self.lock();
            if inner.phase != Phase::Testing {
                return;
            }
            // Ended early (exit combo, button, failsafe): keep the partial result.
            let (done, total) = Self::current_progress(&inner);
            if let Some(run) = inner.run.as_mut() {
                run.abort(done, total);
            }
            inner.phase = Phase::Setup;
            inner.test_id += 1; // cancels this test's failsafe timer and any pending advance
            if let Some(hook) = &inner.hook {
                hook.disarm();
            }
            // Back to the user's keyboard lock, if it was on before the test.
            if inner.locked {
                Self::arm_lock(&inner);
            }
            inner.session.reset();
            self.push_lighting(&inner, Instant::now());
            inner.settings.clone()
        };
        self.set_window_mode(&s, false);
    }

    /// Alt+R / the Reset progress button: only during a test (outside one, Alt+R reaches us
    /// while the Lock is on and must not wipe the setup screen's progress).
    pub fn reset_test(&self) {
        let mut inner = self.lock();
        if inner.phase != Phase::Testing {
            return;
        }
        inner.session.reset();
        inner.devices.reset_selected();
        self.push_lighting(&inner, Instant::now());
        drop(inner);
        self.emit();
    }

    /// Clears all progress: keys, every device, and the last run's results.
    pub fn reset_all(&self) {
        {
            let mut inner = self.lock();
            if inner.phase == Phase::Testing {
                return;
            }
            inner.session.reset();
            inner.devices.reset_all();
            inner.run = None;
            self.push_lighting(&inner, Instant::now());
        }
        self.emit();
    }

    /// Reloads everything: settings from disk, the device list, and the `OpenRGB` connection
    /// (which first gives the keyboard its own lighting back, then takes it over again).
    pub fn reload(self: &Arc<Self>) {
        let settings = {
            let mut inner = self.lock();
            if inner.phase == Phase::Testing {
                return;
            }
            inner.settings = crate::load_settings(&self.settings_path);
            inner.run = None;
            Self::rebuild_session(&mut inner);
            inner.devices = Devices::new(&inner.settings.hidden_devices);
            // Dropping the old monitor stops it; the new one lists every device afresh.
            inner.monitor = None;
            inner.monitor = Some(self.start_monitor());
            if let Some(hook) = &inner.hook {
                hook.set_combos(ExitCombos::from(&inner.settings.exit));
            }
            self.apply_capture(&mut inner);
            inner.settings.clone()
        };
        tracing::info!("reloaded");
        self.connect_lighting(&settings);
        self.emit();
    }

    /// Ends any test, gives the keyboard its own lighting back, then exits. Returns at once:
    /// the window is hidden and the waiting happens on a worker thread, so the UI thread never
    /// blocks. A second request while that runs exits immediately.
    pub fn quit(&self) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            tracing::warn!("quit requested again: exiting now");
            self.handle.exit(0);
            return;
        }
        if let Some(window) = self.handle.get_webview_window("main")
            && let Err(e) = window.hide()
        {
            tracing::debug!("hiding the window on quit failed: {e}");
        }
        let me = self.me.upgrade();
        let spawned = me.map(|me| {
            std::thread::Builder::new()
                .name("quit".into())
                .spawn(move || me.finish_quit())
        });
        if !matches!(spawned, Some(Ok(_))) {
            tracing::warn!("no quit thread; restoring on this thread");
            self.finish_quit();
        }
    }

    /// The blocking part of [`Self::quit`].
    fn finish_quit(&self) {
        let (tx, rx) = mpsc::channel();
        // Release first: ending a test must not re-arm the lock while exiting.
        {
            let mut inner = self.lock();
            inner.locked = false;
            if let Some(hook) = &inner.hook {
                hook.disarm();
            }
        }
        self.end_test();
        let restore = self.lock().settings.lighting.restore_on_exit;
        self.send(Command::End {
            restore,
            done: Some(tx),
        });
        // No reply within the timeout (or no test running) still exits.
        let _ = rx.recv_timeout(RESTORE_TIMEOUT);
        self.handle.exit(0);
    }

    pub fn reconnect(&self) {
        self.connect_lighting(&self.lock().settings);
    }

    /// The configured `OpenRGB` SDK server address.
    pub fn openrgb_addr(&self) -> Option<std::net::SocketAddr> {
        use std::net::ToSocketAddrs;
        let (host, port) = {
            let inner = self.lock();
            (
                inner.settings.lighting.host.clone(),
                inner.settings.lighting.port,
            )
        };
        (host.as_str(), port).to_socket_addrs().ok()?.next()
    }

    /// The lighting worker is talking to an `OpenRGB` server (even about a device it cannot
    /// drive), so `OpenRGB` is installed and running.
    pub fn openrgb_answered(&self) -> bool {
        matches!(
            self.lock().device,
            DeviceStatus::Connected { .. } | DeviceStatus::Unsupported { .. }
        )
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
            if hidden {
                list.retain(|h| h != id);
                list.push(id.to_owned());
            } else {
                // Also drops an entry by USB ids alone (Windows or older versions), which may
                // have hidden this device; it un-hides others with the same ids too.
                list.retain(|h| !crate::devices::hidden_matches(h, id));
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
        // The screen shows exactly what is sent to the keyboard.
        let lighting = Self::lighting(&inner);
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
                color: match &inner.game {
                    // Keys outside the minefield go dark while the game is on.
                    Some(g) => g.color(k.code, now).unwrap_or(GAME_OFF),
                    None => s.key_color(k.code, &lighting, now),
                },
                game_label: inner.game.as_ref().and_then(|g| g.label(k.code, now)),
                held: s.held().contains(&k.code),
                tested: s.tested().contains(&k.code),
            })
            .collect();
        // Progress is the selected device's: the key session for keyboards, controls otherwise.
        let (done, total) = Self::current_progress(&inner);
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
            locked: inner.locked,
            run: inner.run.as_ref().map(Run::view),
            game: inner.game.as_ref().map(|g| g.view(now)),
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
