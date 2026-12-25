//! `OpenRGB` worker: owns the SDK connection and applies colour updates in order.

use anyhow::{Context, Result, anyhow, bail};
use input_tester_core::Rgb;
use input_tester_core::device::usb_ids;
use openrgb2::{Color, ColorMode, Controller, DeviceType, ModeData, ModeFlag, OpenRgbClient};
use serde::Serialize;
use std::time::Duration;
use tokio::sync::mpsc;

const CLIENT_NAME: &str = "input-tester";
/// Highest SDK protocol `openrgb2` 0.4 speaks. (Requesting 5 does not work: its handshake
/// always negotiates with 6 and then misreads the replies.)
///
/// Known `openrgb2` weakness: on 6 every LED update waits for an acknowledgement under a 1 s
/// timeout, and a timeout firing mid-packet leaves the stream desynchronised
/// (`expected OpenRGB magic value`). The worker therefore never reuses a connection after an
/// error and reconnects with backoff.
const PROTOCOL_VERSION: u32 = 6;

/// Reconnect delays after a lost connection; the last one repeats.
const BACKOFF: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(30),
];

pub enum Command {
    /// (Re)connect and pick a keyboard; `None` device picks the first keyboard.
    Connect {
        host: String,
        port: u16,
        device: Option<String>,
    },
    /// Restore the device's own lighting and drop the connection.
    Disconnect,
    Apply(Vec<Rgb>),
    /// Put the remembered mode and colours back (if `restore`), then reply.
    End {
        restore: bool,
        done: Option<std::sync::mpsc::Sender<()>>,
    },
}

/// What the UI is told about the device.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum DeviceStatus {
    #[default]
    Disabled,
    Connecting,
    Connected {
        name: String,
        leds: usize,
    },
    Error {
        message: String,
        /// Nothing answered at the address: `OpenRGB` may be missing or not running (the UI
        /// offers to install or start it). Other errors are retried quietly.
        unreachable: bool,
    },
    /// Connected, but the device cannot be driven live; not retried until the next Reload.
    Unsupported {
        name: String,
        message: String,
    },
}

/// The SDK server did not accept the connection.
#[derive(Debug)]
struct Unreachable(String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

/// The device has no mode the app can drive live; retrying cannot help.
#[derive(Debug)]
struct NoLiveMode {
    device: String,
    message: String,
}

impl std::fmt::Display for NoLiveMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NoLiveMode {}

/// What the mode choice needs to know about one mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModeTraits<'a> {
    name: &'a str,
    per_led: bool,
    /// Every change is written to the device's own memory.
    auto_save: bool,
    /// Has a speed or direction setting: an effect, not a still colour per LED.
    animated: bool,
}

impl<'a> From<&'a ModeData> for ModeTraits<'a> {
    fn from(m: &'a ModeData) -> Self {
        Self {
            name: m.name(),
            per_led: m.color_mode() == ColorMode::PerLED,
            auto_save: m.flags().contains(ModeFlag::AutomaticSave),
            animated: m.flags().contains(ModeFlag::HasSpeed)
                || m.flags().contains(ModeFlag::HasDirectionLR)
                || m.flags().contains(ModeFlag::HasDirectionUD)
                || m.flags().contains(ModeFlag::HasDirectionHV),
        }
    }
}

/// Picks the mode to drive the LEDs in: per-LED colours that are not saved to the device.
///
/// `openrgb2` only accepts a mode literally named "Direct"; devices name theirs differently
/// (`EVision` keyboards: "Custom"), so the colour mode decides. A mode that saves every change
/// (`AutomaticSave`) is refused: live frames would rewrite the device's memory many times a
/// second. So is an effect mode (speed or direction settings, like a per-LED "Breathing"),
/// unless it is named like a still mode ("Direct", "Custom", "Static"). Returns the mode's
/// index, or the reason none fits.
fn live_mode(device: &str, modes: &[ModeTraits<'_>]) -> Result<usize, NoLiveMode> {
    let still = |m: &ModeTraits<'_>| {
        !m.animated
            || ["direct", "custom", "static"]
                .iter()
                .any(|n| m.name.eq_ignore_ascii_case(n))
    };
    let usable = |m: &ModeTraits<'_>| m.per_led && !m.auto_save && still(m);
    let direct = modes
        .iter()
        .position(|m| usable(m) && m.name.eq_ignore_ascii_case("direct"));
    if let Some(index) = direct.or_else(|| modes.iter().position(usable)) {
        return Ok(index);
    }
    let message = match modes.iter().find(|m| m.per_led && m.auto_save) {
        Some(saving) => format!(
            "{device} has no live per-LED mode in this OpenRGB build: its per-LED mode \
             \"{}\" saves every change to the device's memory. Per-key lighting is off; \
             testing works without it.",
            saving.name
        ),
        None if modes.iter().any(|m| m.per_led) => format!(
            "{device} has no still per-LED mode in this OpenRGB build (only effects). Per-key \
             lighting is off; testing works without it."
        ),
        None => format!(
            "{device} has no per-LED lighting mode in this OpenRGB build. Per-key lighting is \
             off; testing works without it."
        ),
    };
    Err(NoLiveMode {
        device: device.to_owned(),
        message,
    })
}

/// Reports from the worker back to the app.
pub enum Report {
    Status(DeviceStatus),
    /// LED names of the selected device, in device order.
    Device {
        led_names: Vec<String>,
    },
    /// Every `OpenRGB` device's USB vendor/product id and name, for naming input devices.
    Names(Vec<(u16, u16, String)>),
}

struct Connection {
    // Kept alive: the controller talks through the client's protocol handle.
    _client: OpenRgbClient,
    controller: Controller,
    saved: Option<Saved>,
    /// Host, port and device name it was made with, to reconnect for a restore.
    target: Target,
}

/// Lighting state from before the test.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    colors: Vec<Color>,
    mode: String,
}

/// Host, port and device name of a connection.
type Target = (String, u16, Option<String>);

/// A device's own lighting that is not restored yet, kept while there is no connection to
/// restore it through (after an error, during the reconnect backoff).
#[derive(Debug, Clone, PartialEq)]
struct Stash {
    target: Target,
    saved: Saved,
}

/// How long each step of a restore may take: the restore over the live connection, and
/// connecting and restoring again over a fresh one.
const STEP_TIMEOUT: Duration = Duration::from_millis(1500);

/// How long connecting, or taking the device over, may take before the worker gives up and
/// retries: so a queued `End` (quit) never waits behind a stuck server.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// The most an `End` (quit) may take in all, every restore attempt included; `App::quit` waits
/// this long plus a margin. Three steps fit with room to spare.
pub const END_BUDGET: Duration = Duration::from_secs(5);

/// The original lighting of `target` after a take-over that read `taken` from the device:
/// an unrestored stash of the same target wins, since after a failed restore the device shows
/// the app's own colours. A stash of another target is left alone (it is restored separately).
fn original(stash: &mut Option<Stash>, target: &Target, taken: Saved) -> Saved {
    if stash.as_ref().is_some_and(|s| &s.target == target)
        && let Some(s) = stash.take()
    {
        return s.saved;
    }
    taken
}

/// When to reconnect after an error, and how many retries have failed in a row.
struct Retry {
    failures: usize,
    at: tokio::time::Instant,
}

pub fn spawn(report: impl Fn(Report) + Send + Sync + 'static) -> mpsc::UnboundedSender<Command> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Command>();
    tauri::async_runtime::spawn(async move {
        let mut conn: Option<Connection> = None;
        // The last Connect, kept while lighting is wanted (cleared by Disconnect/End).
        let mut target: Option<Target> = None;
        let mut retry: Option<Retry> = None;
        // A device's own lighting not restored yet, kept across reconnects (see `Stash`).
        let mut stash: Option<Stash> = None;
        loop {
            let mut cmd = if let Some(r) = retry.as_ref() {
                tokio::select! {
                    next = rx.recv() => match next { Some(c) => c, None => break },
                    () = tokio::time::sleep_until(r.at) => {
                        let r = retry.take().map_or(0, |r| r.failures);
                        tracing::info!(attempt = r + 1, "openrgb: reconnecting");
                        let Some((host, port, device)) = target.clone() else { continue };
                        retry = attempt(Command::Connect { host, port, device }, &mut conn, &mut stash, &report, r, true).await;
                        continue;
                    }
                }
            } else {
                match rx.recv().await {
                    Some(c) => c,
                    None => break,
                }
            };
            // Only the newest colour frame matters; skip frames already superseded.
            while matches!(cmd, Command::Apply(_)) {
                match rx.try_recv() {
                    Ok(next) => cmd = next,
                    Err(_) => break,
                }
            }
            match &cmd {
                // The stash is settled by `handle`: restored on Disconnect/End and before a
                // Connect to another device, or used as the original for the same device.
                Command::Connect { host, port, device } => {
                    target = Some((host.clone(), *port, device.clone()));
                    retry = None;
                }
                Command::Disconnect | Command::End { .. } => {
                    target = None;
                    retry = None;
                }
                // While waiting to reconnect there is nothing to apply to.
                Command::Apply(_) if retry.is_some() => continue,
                Command::Apply(_) => {}
            }
            let wanted = target.is_some();
            if let Some(r) = attempt(cmd, &mut conn, &mut stash, &report, 0, wanted).await
                && wanted
            {
                retry = Some(r);
            }
        }
    });
    tx
}

/// Runs one command. On failure drops the connection, reports the error, and returns the
/// next retry (`failures` counts earlier failed reconnects, for the backoff).
async fn attempt(
    cmd: Command,
    conn: &mut Option<Connection>,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
    failures: usize,
    retrying: bool,
) -> Option<Retry> {
    let e = handle(cmd, conn, stash, report).await.err()?;
    if let Some(unsupported) = e.downcast_ref::<NoLiveMode>() {
        // Nothing was changed on the device; let it go and wait for the next Reload. A stash
        // (from an earlier take-over) stays, to be restored on quit.
        *conn = None;
        tracing::info!("openrgb: {unsupported}");
        report(Report::Device {
            led_names: Vec::new(),
        });
        report(Report::Status(DeviceStatus::Unsupported {
            name: unsupported.device.clone(),
            message: unsupported.message.clone(),
        }));
        return None;
    }
    // After any protocol error the stream may be out of sync: never reuse it. Keep the
    // original lighting, so the reconnect does not save the app's own colours as "original".
    // An older unrestored stash of the same device is its real original (a take-over after a
    // failed restore reads the app's own colours): never overwrite it.
    if let Some(c) = conn.take()
        && let Some(saved) = c.saved
        && stash.as_ref().is_none_or(|s| s.target != c.target)
    {
        *stash = Some(Stash {
            target: c.target,
            saved,
        });
    }
    let delay = BACKOFF[failures.min(BACKOFF.len() - 1)];
    tracing::warn!("openrgb: {e:#}; retrying in {}s", delay.as_secs());
    report(Report::Status(DeviceStatus::Error {
        message: if retrying {
            format!("{e:#} (reconnecting automatically)")
        } else {
            format!("{e:#}")
        },
        unreachable: e.downcast_ref::<Unreachable>().is_some(),
    }));
    Some(Retry {
        failures: failures + 1,
        at: tokio::time::Instant::now() + delay,
    })
}

async fn handle(
    cmd: Command,
    conn: &mut Option<Connection>,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    match cmd {
        Command::Connect { host, port, device } => {
            let target: Target = (host, port, device);
            // Give the previous device its own lighting back before letting go of it; what
            // cannot be restored now is stashed.
            if let Err(e) = end_with_retry(conn, true, stash, report).await {
                tracing::warn!("restoring lighting before reconnect failed: {e:#}");
            }
            *conn = None;
            // Another device's unrestored lighting: one bounded try before moving on.
            if stash.as_ref().is_some_and(|s| s.target != target)
                && let Err(e) = restore_stash(stash, report).await
            {
                tracing::warn!("restoring the previous device's lighting failed: {e:#}");
                *stash = None;
            }
            report(Report::Status(DeviceStatus::Connecting));
            let (host, port, device) = &target;
            let (c, names) =
                tokio::time::timeout(CONNECT_TIMEOUT, connect(host, *port, device.as_deref()))
                    .await
                    .unwrap_or_else(|_| {
                        Err(Unreachable(format!(
                            "OpenRGB at {host}:{port} did not answer within {}s",
                            CONNECT_TIMEOUT.as_secs()
                        ))
                        .into())
                    })?;
            report(Report::Names(names));
            // In `conn` before the take-over, so a take-over cut off mid-way (or failing) still
            // leaves its saved state for `attempt` to stash.
            let c = conn.insert(c);
            tokio::time::timeout(CONNECT_TIMEOUT, take_over(c))
                .await
                .unwrap_or_else(|_| Err(anyhow!("taking over the device timed out")))?;
            report_device(c, report);
            c.saved = c.saved.take().map(|taken| original(stash, &target, taken));
            report_connected(c, report);
        }
        Command::Disconnect => {
            let mut result = end_with_retry(conn, true, stash, report).await;
            *conn = None;
            if result.is_ok() {
                result = restore_stash(stash, report).await;
            }
            report(Report::Status(DeviceStatus::Disabled));
            result?;
        }
        Command::Apply(colors) => {
            if let Some(c) = conn.as_ref().filter(|c| c.saved.is_some()) {
                let colors = colors.into_iter().map(|c| Color::new(c.r, c.g, c.b));
                tokio::time::timeout(STEP_TIMEOUT, c.controller.set_leds(colors))
                    .await
                    .unwrap_or_else(|_| {
                        Err(openrgb2::OpenRgbError::ProtocolError(
                            "timed out".to_owned(),
                        ))
                    })
                    .context("setting LED colours")?;
            }
        }
        Command::End { restore, done } => {
            let work = async {
                let mut result = end_with_retry(conn, restore, stash, report).await;
                // Quitting during the reconnect backoff: the stash is all that is left.
                if restore && result.is_ok() {
                    result = restore_stash(stash, report).await;
                }
                result
            };
            let result = tokio::time::timeout(END_BUDGET, work)
                .await
                .unwrap_or_else(|_| {
                    Err(anyhow!(
                        "restoring the lighting took longer than {}s",
                        END_BUDGET.as_secs()
                    ))
                });
            if let Some(done) = done {
                // The waiter may have given up (exit timeout); nothing to do then.
                let _ = done.send(());
            }
            result?;
        }
    }
    Ok(())
}

/// Remembers the device's mode and colours, then switches it to direct control. The app drives
/// the lighting from then on, until `End` or `Disconnect` puts the remembered state back.
async fn take_over(c: &mut Connection) -> Result<()> {
    c.saved = None;
    c.controller
        .sync_controller_data()
        .await
        .context("reading device state")?;
    // `active_mode()` panics (inside openrgb2) for a device without modes.
    if c.controller.modes().is_empty() {
        bail!("{} reports no lighting modes.", c.controller.name());
    }
    let traits: Vec<ModeTraits<'_>> = c.controller.modes().iter().map(ModeTraits::from).collect();
    let index = live_mode(c.controller.name(), &traits)?;
    let mode = c.controller.active_mode().name().to_owned();
    let colors = c.controller.colors().to_vec();
    let live = c
        .controller
        .mode_iter()
        .nth(index)
        .ok_or_else(|| anyhow!("mode {index} vanished"))?;
    let mut builder = live.builder();
    // Full brightness where the mode has a brightness setting (as openrgb2's own switch does).
    if let Err(e) = builder.set_max_brightness() {
        tracing::debug!("mode {:?} has no brightness setting: {e}", live.name());
    }
    // Saved before the switch, so a switch that fails or is cut off half-way can still be
    // undone. (Apply only runs after this command, so nothing writes colours in between.)
    tracing::info!(%mode, "saved lighting state; app drives the lighting now");
    c.saved = Some(Saved { colors, mode });
    tracing::debug!(mode = live.name(), "switching to the live per-LED mode");
    builder
        .execute(&c.controller)
        .await
        .context("switching to the live per-LED mode")?;
    Ok(())
}

/// Connects and picks the device to drive; also returns every device's USB ids and name.
async fn connect(
    host: &str,
    port: u16,
    device: Option<&str>,
) -> Result<(Connection, Vec<(u16, u16, String)>)> {
    let mut client = match OpenRgbClient::connect_to((host, port), PROTOCOL_VERSION).await {
        Ok(c) => c,
        // The TCP connection itself failed: nothing listens there.
        Err(e @ openrgb2::OpenRgbError::ConnectionError { .. }) => {
            return Err(Unreachable(format!("connecting to OpenRGB at {host}:{port}: {e}")).into());
        }
        Err(e) => return Err(e).with_context(|| format!("connecting to OpenRGB at {host}:{port}")),
    };
    client
        .set_name(CLIENT_NAME)
        .await
        .context("setting client name")?;
    let controllers = client
        .get_all_controllers()
        .await
        .context("listing devices")?;
    // First name per id wins: one USB device can appear as several OpenRGB devices. On Linux
    // the location is a hidraw node, whose ids are read from sysfs (only for a local server:
    // the node names a device on the machine OpenRGB runs on).
    let local = crate::hidraw::is_local_host(host);
    let mut names: Vec<(u16, u16, String)> = Vec::new();
    for c in controllers.iter() {
        let ids = match usb_ids(c.location()) {
            (Some(vid), Some(pid)) => Some((vid, pid)),
            _ if local => crate::hidraw::usb_ids(c.location()),
            _ => None,
        };
        if let Some((vid, pid)) = ids
            && !names.iter().any(|(v, p, _)| (*v, *p) == (vid, pid))
        {
            names.push((vid, pid, c.name().to_owned()));
        }
    }
    let controller = controllers
        .into_iter()
        .find(|c| match device {
            Some(name) => c.name() == name,
            None => c.device_type() == DeviceType::Keyboard,
        })
        .ok_or_else(|| match device {
            Some(name) => anyhow!("No OpenRGB device named {name:?}."),
            None => anyhow!("OpenRGB reports no keyboard."),
        })?;
    tracing::info!(
        device = controller.name(),
        leds = controller.num_leds(),
        "openrgb connected"
    );
    let conn = Connection {
        _client: client,
        controller,
        saved: None,
        target: (host.to_owned(), port, device.map(str::to_owned)),
    };
    Ok((conn, names))
}

/// [`end`], and when restoring failed, once more over a fresh connection (the old stream may
/// be out of sync), so the device's own lighting is not lost to one bad reply.
async fn end_with_retry(
    conn: &mut Option<Connection>,
    restore: bool,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    // A stuck connection must not eat the whole quit budget; `end` keeps the saved state
    // until it succeeded, so a cut-off attempt can still be retried.
    let first = match tokio::time::timeout(STEP_TIMEOUT, end(conn.as_mut(), restore, report)).await
    {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => e,
        Err(_) => anyhow!("restoring the lighting timed out"),
    };
    if !restore {
        return Err(first);
    }
    let Some(Connection {
        saved: Some(saved),
        target,
        ..
    }) = conn.take()
    else {
        return Err(first);
    };
    tracing::warn!("restoring lighting failed: {first:#}; retrying over a new connection");
    *stash = Some(Stash { target, saved });
    restore_stash(stash, report)
        .await
        .with_context(|| format!("{first:#}; then restoring over a new connection"))
}

/// Restores a stashed lighting over a fresh connection, each step within [`STEP_TIMEOUT`].
/// On failure the stash is kept.
async fn restore_stash(stash: &mut Option<Stash>, report: &impl Fn(Report)) -> Result<()> {
    let Some(Stash { target, saved }) = stash.take() else {
        return Ok(());
    };
    let (host, port, device) = &target;
    let connected =
        tokio::time::timeout(STEP_TIMEOUT, connect(host, *port, device.as_deref())).await;
    let mut fresh = match connected {
        Ok(Ok((fresh, _))) => fresh,
        Ok(Err(e)) => {
            *stash = Some(Stash { target, saved });
            return Err(e.context("reconnecting to restore the lighting"));
        }
        Err(_) => {
            *stash = Some(Stash { target, saved });
            bail!("reconnecting to restore the lighting timed out");
        }
    };
    fresh.saved = Some(saved);
    let restored = tokio::time::timeout(STEP_TIMEOUT, end(Some(&mut fresh), true, report)).await;
    let result = match restored {
        Ok(r) => r.context("restoring the lighting over a new connection"),
        Err(_) => Err(anyhow!(
            "restoring the lighting over a new connection timed out"
        )),
    };
    // `end` keeps the saved state until it succeeded.
    if let Some(saved) = fresh.saved.take() {
        *stash = Some(Stash { target, saved });
    } else {
        tracing::info!("restored the stashed lighting");
    }
    result
}

/// Puts the remembered lighting back (if `restore`) and forgets it. On failure the remembered
/// state is kept, so a retry can still restore it.
async fn end(conn: Option<&mut Connection>, restore: bool, report: &impl Fn(Report)) -> Result<()> {
    let Some(c) = conn else { return Ok(()) };
    let Some(saved) = c.saved.as_ref() else {
        return Ok(());
    };
    if restore {
        // Colours first, while the device is still in the app's live per-LED mode (writing
        // them there is harmless): OpenRGB keeps one colour buffer per device, and an effect
        // mode does not use or reset it, so this is the only point to put it back.
        c.controller
            .set_leds(saved.colors.clone())
            .await
            .context("restoring colours")?;
        // Then the mode, looked up by name (the controller data was re-read and indices could
        // drift).
        let per_led = c
            .controller
            .modes()
            .iter()
            .find(|m| m.name() == saved.mode)
            .is_some_and(|m| m.color_mode() == ColorMode::PerLED);
        if let Some(m) = c.controller.mode_iter().find(|m| m.name() == saved.mode) {
            m.builder()
                .execute(&c.controller)
                .await
                .context("restoring mode")?;
        }
        // Some controllers reload stored colours on a mode change; a per-LED mode gets its
        // colours once more. (Never in an effect mode: that can force some devices to static.)
        if per_led {
            c.controller
                .set_leds(saved.colors.clone())
                .await
                .context("restoring colours")?;
        }
        tracing::info!(mode = %saved.mode, "lighting restored");
    }
    c.saved = None;
    // Re-read either way, so the UI shows what the keyboard shows now.
    c.controller
        .sync_controller_data()
        .await
        .context("reading device state")?;
    report_device(c, report);
    Ok(())
}

fn report_connected(c: &Connection, report: &impl Fn(Report)) {
    report(Report::Status(DeviceStatus::Connected {
        name: c.controller.name().to_owned(),
        leds: c.controller.num_leds(),
    }));
}

fn report_device(c: &Connection, report: &impl Fn(Report)) {
    let led_names = c
        .controller
        .led_iter()
        .map(|l| l.name().to_owned())
        .collect();
    report(Report::Device { led_names });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(name: &str, per_led: bool, auto_save: bool) -> ModeTraits<'_> {
        ModeTraits {
            name,
            per_led,
            auto_save,
            animated: false,
        }
    }

    fn saved(mode: &str) -> Saved {
        Saved {
            colors: vec![Color::new(1, 2, 3)],
            mode: mode.to_owned(),
        }
    }

    fn target(device: &str) -> Target {
        ("127.0.0.1".to_owned(), 6742, Some(device.to_owned()))
    }

    #[test]
    fn an_unrestored_stash_of_the_same_device_is_the_original() {
        let mut stash = Some(Stash {
            target: target("kbd"),
            saved: saved("Rainbow"),
        });
        // After a failed restore the device shows the app's own Direct colours.
        let got = original(&mut stash, &target("kbd"), saved("Direct"));
        assert_eq!(got, saved("Rainbow"));
        assert_eq!(stash, None, "used up");
    }

    #[test]
    fn a_stash_of_another_device_is_never_overwritten() {
        let other = Some(Stash {
            target: target("mouse"),
            saved: saved("Breathing"),
        });
        let mut stash = other.clone();
        let got = original(&mut stash, &target("kbd"), saved("Static"));
        assert_eq!(got, saved("Static"), "the new device's own state");
        assert_eq!(stash, other, "kept for its own restore");
        assert_eq!(
            original(&mut None, &target("kbd"), saved("Static")),
            saved("Static")
        );
    }

    fn effect(name: &str) -> ModeTraits<'_> {
        ModeTraits {
            animated: true,
            ..mode(name, true, false)
        }
    }

    #[test]
    fn per_led_effects_are_not_used() {
        // MSI boards: per-LED "Breathing" and "Flashing" with speed settings.
        let modes = [effect("Breathing"), effect("Flashing")];
        let message = live_mode("Board", &modes)
            .err()
            .map_or_default(|e| e.message);
        assert!(message.contains("only effects"), "{message}");
        let modes = [effect("Breathing"), effect("Static")];
        assert_eq!(
            live_mode("Board", &modes).ok(),
            Some(1),
            "a still name is trusted"
        );
    }

    #[test]
    fn direct_wins_over_other_per_led_modes() {
        let modes = [
            mode("Static", true, false),
            mode("Direct", true, false),
            mode("Breathing", true, false),
        ];
        assert_eq!(live_mode("Mouse", &modes).ok(), Some(1));
    }

    #[test]
    fn a_differently_named_per_led_mode_is_used() {
        let modes = [
            mode("Spectrum Cycle", false, false),
            mode("Custom", true, false),
        ];
        assert_eq!(live_mode("Keyboard", &modes).ok(), Some(1));
    }

    #[test]
    fn modes_that_save_every_change_are_refused() {
        // The EVision 320F:505B in stock OpenRGB: per-LED only through a self-saving mode.
        let modes = [mode("Custom", true, true), mode("Static", false, true)];
        let err = live_mode("EVision Keyboard 320F:505B", &modes).err();
        let message = err.map_or_default(|e| e.message);
        assert!(message.contains("no live per-LED mode"), "{message}");
        assert!(message.contains("\"Custom\""), "{message}");
    }

    #[test]
    fn no_per_led_mode_at_all() {
        let modes = [mode("Rainbow", false, false)];
        let message = live_mode("Strip", &modes)
            .err()
            .map_or_default(|e| e.message);
        assert!(message.contains("no per-LED lighting mode"), "{message}");
    }
}
