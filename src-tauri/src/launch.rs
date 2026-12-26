//! Command-line actions on the app (`--test`, `--device`, `--stop`). A child module of
//! `state`, so it reads the app's private state directly.
//!
//! Right after launch `OpenRGB` is still connecting, and a test is refused then (the arriving
//! device map would wipe its progress). So `--test` waits until the lighting has settled, for
//! at most [`READY_WAIT`], and tries again if it is refused anyway. Devices are listed by a
//! background monitor, so `--device` waits up to [`DEVICE_WAIT`] for its device to appear.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use crate::lighting::DeviceStatus;

use super::{App, Phase};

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

impl App {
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
    use super::{DeviceStatus, ready};

    fn connected(leds: usize) -> DeviceStatus {
        DeviceStatus::Connected {
            name: "kb".to_owned(),
            leds,
        }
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
