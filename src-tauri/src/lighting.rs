//! `OpenRGB` worker: owns the SDK connection and applies colour updates in order.

use anyhow::{Context, Result, anyhow, bail};
use input_tester_core::Rgb;
use input_tester_core::device::usb_ids;
use openrgb2::{Color, Controller, ControllerModeKind, DeviceType, OpenRgbClient};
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
}

/// Lighting state from before the test.
struct Saved {
    colors: Vec<Color>,
    mode: String,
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
        let mut target: Option<(String, u16, Option<String>)> = None;
        let mut retry: Option<Retry> = None;
        // The keyboard's own lighting from the first take-over, kept across reconnects.
        let mut stash: Option<Saved> = None;
        loop {
            let mut cmd = if let Some(r) = retry.as_ref() {
                tokio::select! {
                    next = rx.recv() => match next { Some(c) => c, None => break },
                    () = tokio::time::sleep_until(r.at) => {
                        let r = retry.take().map_or(0, |r| r.failures);
                        tracing::info!(attempt = r + 1, "openrgb: reconnecting");
                        let Some((host, port, device)) = target.clone() else { continue };
                        retry = attempt(Command::Connect { host, port, device }, &mut conn, &mut stash, &report, r).await;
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
                Command::Connect { host, port, device } => {
                    let next = (host.clone(), *port, device.clone());
                    // Same keyboard (e.g. Reload after a dropped connection): keep its
                    // original lighting. Another target starts over.
                    if target.as_ref() != Some(&next) {
                        stash = None;
                    }
                    target = Some(next);
                    retry = None;
                }
                Command::Disconnect | Command::End { .. } => {
                    target = None;
                    retry = None;
                    // Nothing to restore through anymore once the connection is gone.
                    if conn.is_none() {
                        stash = None;
                    }
                }
                // While waiting to reconnect there is nothing to apply to.
                Command::Apply(_) if retry.is_some() => continue,
                Command::Apply(_) => {}
            }
            let wanted = target.is_some();
            if let Some(r) = attempt(cmd, &mut conn, &mut stash, &report, 0).await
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
    stash: &mut Option<Saved>,
    report: &impl Fn(Report),
    failures: usize,
) -> Option<Retry> {
    let e = handle(cmd, conn, stash, report).await.err()?;
    // After any protocol error the stream may be out of sync: never reuse it. Keep the
    // original lighting, so the reconnect does not save the app's own colours as "original".
    if let Some(saved) = conn.take().and_then(|c| c.saved) {
        *stash = Some(saved);
    }
    let delay = BACKOFF[failures.min(BACKOFF.len() - 1)];
    tracing::warn!("openrgb: {e:#}; retrying in {}s", delay.as_secs());
    report(Report::Status(DeviceStatus::Error {
        message: format!("{e:#} (reconnecting automatically)"),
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
    stash: &mut Option<Saved>,
    report: &impl Fn(Report),
) -> Result<()> {
    match cmd {
        Command::Connect { host, port, device } => {
            // Give the previous device its own lighting back before letting go of it.
            if let Err(e) = end(conn.as_mut(), true, report).await {
                tracing::warn!("restoring lighting before reconnect failed: {e:#}");
            }
            *conn = None;
            report(Report::Status(DeviceStatus::Connecting));
            let (mut c, names) = connect(&host, port, device.as_deref()).await?;
            report(Report::Names(names));
            report_device(&c, report);
            take_over(&mut c).await?;
            // Reconnecting after an error: the real original state is the stashed one.
            if let Some(original) = stash.take() {
                c.saved = Some(original);
            }
            report_connected(&c, report);
            *conn = Some(c);
        }
        Command::Disconnect => {
            let result = end(conn.as_mut(), true, report).await;
            *conn = None;
            report(Report::Status(DeviceStatus::Disabled));
            result?;
        }
        Command::Apply(colors) => {
            if let Some(c) = conn.as_ref().filter(|c| c.saved.is_some()) {
                let colors = colors.into_iter().map(|c| Color::new(c.r, c.g, c.b));
                c.controller
                    .set_leds(colors)
                    .await
                    .context("setting LED colours")?;
            }
        }
        Command::End { restore, done } => {
            let result = end(conn.as_mut(), restore, report).await;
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
    let mode = c.controller.active_mode().name().to_owned();
    let colors = c.controller.colors().to_vec();
    c.controller
        .set_controllable_mode()
        .await
        .context("switching to direct mode")?;
    // Only now may Apply write colours: everything it changes can be put back.
    tracing::info!(%mode, "saved lighting state; app drives the lighting now");
    c.saved = Some(Saved { colors, mode });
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
    // First name per id wins: one USB device can appear as several OpenRGB devices.
    let mut names: Vec<(u16, u16, String)> = Vec::new();
    for c in controllers.iter() {
        if let (Some(vid), Some(pid)) = usb_ids(c.location())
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
    };
    Ok((conn, names))
}

async fn end(conn: Option<&mut Connection>, restore: bool, report: &impl Fn(Report)) -> Result<()> {
    let Some(c) = conn else { return Ok(()) };
    let Some(saved) = c.saved.take() else {
        return Ok(());
    };
    if restore {
        // Mode first: some controllers reload stored colours on a mode change. Looked up by
        // name, since the controller data was re-read and indices could drift.
        let mut direct = false;
        if let Some(m) = c.controller.mode_iter().find(|m| m.name() == saved.mode) {
            direct = m.kind() == ControllerModeKind::Direct;
            m.builder()
                .execute(&c.controller)
                .await
                .context("restoring mode")?;
        }
        // Per-LED colours only mean something in direct mode; writing them in an effect mode
        // can force some devices back to static colour.
        if direct {
            c.controller
                .set_leds(saved.colors)
                .await
                .context("restoring colours")?;
        }
    }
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
