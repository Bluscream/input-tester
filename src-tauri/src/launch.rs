//! Starting a test, and the command-line actions on the app (`--test`, `--device`, `--stop`). A child module of
//! `state`, so it reads the app's private state directly.
//!
//! Right after launch `OpenRGB` is still connecting, and a test is refused then (the arriving
//! device map would wipe its progress). So `--test` waits until the lighting has settled, for
//! at most [`READY_WAIT`], and tries again if it is refused anyway. Devices are listed by a
//! background monitor, so `--device` waits up to [`DEVICE_WAIT`] for its device to appear.

use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use crate::lighting::DeviceStatus;

use super::{App, Phase, Run};

/// How long `--test` waits for `OpenRGB` before trying to start regardless.
const READY_WAIT: Duration = Duration::from_secs(15);
/// How long `--device` waits for its device to be listed.
const DEVICE_WAIT: Duration = Duration::from_secs(10);
/// How often they look again meanwhile.
const POLL: Duration = Duration::from_millis(100);

/// Whether a test started now keeps its progress: with lighting on, not before the first
/// connection attempt, not while connecting, and not connected before the LED map arrived.
fn ready(lighting_enabled: bool, device: &DeviceStatus, leds_known: bool) -> bool {
    if !lighting_enabled {
        return true;
    }
    match device {
        DeviceStatus::Disabled | DeviceStatus::Connecting => false,
        DeviceStatus::Connected { leds, .. } => *leds == 0 || leds_known,
        DeviceStatus::Error { .. }
        | DeviceStatus::NotResponding { .. }
        | DeviceStatus::Unsupported { .. } => true,
    }
}

/// Whether the test started as `id` is still the running one.
fn still_runs(phase: Phase, current: u64, id: u64) -> bool {
    phase == Phase::Testing && current == id
}

impl App {
    /// Starts the guided test (not while one runs, `OpenRGB` connects or the app is quitting).
    pub fn start_test(self: &Arc<Self>) {
        self.start_test_for(None);
    }

    /// Starts the test; for a waiting `--test`, only while its `request` is the latest. Checked
    /// under the lock: a stop raises the count first and then ends any test under the lock.
    fn start_test_for(self: &Arc<Self>, request: Option<u64>) {
        let (s, id) = {
            let mut inner = self.lock();
            if request.is_some_and(|r| r != self.test_requests.load(Ordering::SeqCst)) {
                return;
            }
            // Not while quitting either: nothing would end the test and its input block.
            if inner.phase == Phase::Testing || self.quitting.load(Ordering::SeqCst) {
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
            (inner.settings.clone(), inner.test_id)
        };
        // Window first, without the app lock (these are Win32 calls), and before arming:
        // Windows' focus workaround injects an Alt press that an armed hook would count.
        self.set_window_mode(&s, true);
        {
            let inner = self.lock();
            // Ended during the window calls (`--stop`, quit, an exit combo, the last device
            // done)? That released the input already: arming now would block it with no test
            // to end. Every way to end a test changes the test id.
            if !still_runs(inner.phase, inner.test_id, id) {
                let another = inner.phase == Phase::Testing;
                drop(inner);
                tracing::info!("the test was ended while it started");
                if !another {
                    // The end may have reset the window before it was set up.
                    self.set_window_mode(&s, false);
                }
                return;
            }
            let failsafe = Duration::from_secs(u64::from(s.input.failsafe_seconds));
            if let Some(hook) = &inner.hook {
                hook.arm(Self::blocking_for(&inner), failsafe);
            }
            self.push_lighting(&inner, Instant::now());
            // The backend enforces the failsafe on input events; this timer also ends the test
            // (window, lighting) when no input arrives at all.
            let weak = Arc::downgrade(self);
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

    /// Starts the guided test as soon as it would keep its progress (`--test`). Does nothing
    /// if a test is already running, once the app is quitting, or when a stop (`--stop`, an
    /// exit combo) or another `--test` came in while it waited.
    pub fn start_test_when_ready(self: &Arc<Self>) {
        let request = self.test_requests.fetch_add(1, Ordering::SeqCst) + 1;
        let weak = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let deadline = tokio::time::Instant::now() + READY_WAIT;
            loop {
                let Some(app) = weak.upgrade() else { return };
                if app.quitting.load(Ordering::SeqCst)
                    || app.test_requests.load(Ordering::SeqCst) != request
                {
                    tracing::info!("--test: called off before the test started");
                    return;
                }
                let (testing, ready) = {
                    let inner = app.lock();
                    (
                        inner.phase == Phase::Testing,
                        ready(
                            app.lighting_wanted(&inner.settings),
                            &inner.device,
                            !inner.led_names.is_empty(),
                        ),
                    )
                };
                if testing {
                    return;
                }
                let late = tokio::time::Instant::now() >= deadline;
                if ready || late {
                    // `start_test` makes window calls and takes the app lock: not on the async
                    // threads.
                    let starter = Arc::clone(&app);
                    if let Err(e) = tauri::async_runtime::spawn_blocking(move || {
                        starter.start_test_for(Some(request));
                    })
                    .await
                    {
                        tracing::error!("--test: starting the test failed: {e}");
                        return;
                    }
                    if app.lock().phase == Phase::Testing {
                        tracing::info!("--test: test started");
                        return;
                    }
                    if late {
                        tracing::warn!("--test: the test could not be started; giving up");
                        return;
                    }
                }
                drop(app);
                tokio::time::sleep(POLL).await;
            }
        });
    }

    /// Selects the device `id` as soon as it is listed (`--device`); setup screen only.
    pub fn select_device_when_listed(self: &Arc<Self>, id: String) {
        let weak = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let deadline = tokio::time::Instant::now() + DEVICE_WAIT;
            loop {
                let Some(app) = weak.upgrade() else { return };
                let selected = {
                    let mut inner = app.lock();
                    inner.phase == Phase::Setup && inner.devices.select_entry(&id)
                };
                if selected {
                    tracing::info!(id, "--device: selected");
                    app.emit();
                    return;
                }
                if tokio::time::Instant::now() >= deadline {
                    tracing::warn!(id, "--device: no such device listed; nothing selected");
                    return;
                }
                drop(app);
                tokio::time::sleep(POLL).await;
            }
        });
    }

    /// Whether the app is quitting (its window is hidden while the lighting is restored).
    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    /// Ends the test or the game, whichever is running, and calls off a `--test` that still
    /// waits for `OpenRGB` (`--stop`).
    pub fn stop_all(&self) {
        self.stop_test();
        self.stop_game();
    }
}

#[cfg(test)]
mod tests {
    use super::{DeviceStatus, Phase, ready, still_runs};

    fn connected(leds: usize) -> DeviceStatus {
        DeviceStatus::Connected {
            name: "kb".to_owned(),
            leds,
        }
    }

    #[test]
    fn a_test_ended_while_it_starts_does_not_block_the_input() {
        assert!(still_runs(Phase::Testing, 4, 4));
        assert!(!still_runs(Phase::Setup, 5, 4), "ended");
        assert!(
            !still_runs(Phase::Testing, 6, 4),
            "ended, and another one started"
        );
    }

    #[test]
    fn without_lighting_a_test_starts_at_once() {
        for status in [DeviceStatus::Disabled, DeviceStatus::Connecting] {
            assert!(ready(false, &status, false));
        }
    }

    #[test]
    fn waits_for_the_connection_and_the_led_map() {
        assert!(
            !ready(true, &DeviceStatus::Disabled, false),
            "not tried yet"
        );
        assert!(!ready(true, &DeviceStatus::Connecting, false));
        assert!(!ready(true, &connected(104), false), "map not there yet");
        assert!(ready(true, &connected(104), true));
        assert!(ready(true, &connected(0), false), "no LEDs: no map coming");
    }

    #[test]
    fn a_failed_connection_does_not_hold_the_test_back() {
        let error = DeviceStatus::Error {
            message: "refused".to_owned(),
            unreachable: true,
        };
        let stuck = DeviceStatus::NotResponding {
            message: "timeout".to_owned(),
        };
        assert!(ready(true, &error, false));
        assert!(ready(true, &stuck, false));
    }
}
