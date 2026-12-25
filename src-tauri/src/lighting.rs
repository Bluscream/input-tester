//! `OpenRGB` worker: owns the SDK connection and applies colour updates in order.
//!
//! The worker talks to the device only through [`Connector`] and [`Link`], the handful of
//! operations it needs (connect, read the device's state, switch mode, write colours), so its
//! timing and restore rules are tested against a fake (`lighting_tests.rs`). The real
//! implementation over `openrgb2` is in `lighting_openrgb.rs`.

use anyhow::{Result, anyhow, bail};
use input_tester_core::Rgb;
use openrgb2::Color;
use serde::Serialize;
use std::{collections::VecDeque, future::Future, time::Duration};
use tokio::sync::mpsc;

#[path = "lighting_openrgb.rs"]
mod openrgb;
#[cfg(test)]
#[path = "lighting_tests.rs"]
mod tests;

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
    /// A server accepted the connection but stopped answering; retried, and the UI offers no
    /// install or start (`OpenRGB` is there, just stuck).
    NotResponding {
        message: String,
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

/// The SDK server accepted the connection but did not answer in time.
#[derive(Debug)]
struct NotResponding(String);

impl std::fmt::Display for NotResponding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotResponding {}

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
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModeInfo {
    name: String,
    per_led: bool,
    /// Every change is written to the device's own memory.
    auto_save: bool,
    /// Has a speed or direction setting: an effect, not a still colour per LED.
    animated: bool,
}

/// What a device shows right now.
#[derive(Debug, Clone, PartialEq)]
struct DeviceState {
    modes: Vec<ModeInfo>,
    active: String,
    colors: Vec<Color>,
}

/// One connected `OpenRGB` device: the operations the worker uses.
trait Link: Send {
    fn name(&self) -> String;
    fn led_names(&self) -> Vec<String>;
    /// Re-reads the device's modes, active mode and colours.
    fn read_state(&mut self) -> impl Future<Output = Result<DeviceState>> + Send;
    /// Switches to the mode named `mode` (at full brightness if `max_brightness`).
    fn set_mode(
        &mut self,
        mode: &str,
        max_brightness: bool,
    ) -> impl Future<Output = Result<()>> + Send;
    fn set_leds(&mut self, colors: Vec<Color>) -> impl Future<Output = Result<()>> + Send;
}

/// Every `OpenRGB` device's USB vendor id, product id and name.
type Names = Vec<(u16, u16, String)>;

/// Opens [`Link`]s; also returns every device's USB ids and name, for naming input devices.
trait Connector: Send + Sync {
    type Link: Link;
    fn connect(&self, target: &Target) -> impl Future<Output = Result<(Self::Link, Names)>> + Send;
}

/// Picks the mode to drive the LEDs in: per-LED colours that are not saved to the device.
///
/// `openrgb2` only accepts a mode literally named "Direct"; devices name theirs differently
/// (`EVision` keyboards: "Custom"), so the colour mode decides. A mode that saves every change
/// (`AutomaticSave`) is refused: live frames would rewrite the device's memory many times a
/// second. So is an effect mode (speed or direction settings, like a per-LED "Breathing"),
/// unless it is named like a still mode ("Direct", "Custom", "Static"). Returns the mode's
/// index, or the reason none fits.
fn live_mode(device: &str, modes: &[ModeInfo]) -> Result<usize, NoLiveMode> {
    let still = |m: &ModeInfo| {
        !m.animated
            || ["direct", "custom", "static"]
                .iter()
                .any(|n| m.name.eq_ignore_ascii_case(n))
    };
    let usable = |m: &ModeInfo| m.per_led && !m.auto_save && still(m);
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

struct Connection<L> {
    link: L,
    saved: Option<Saved>,
    /// Host, port and device name it was made with, to reconnect for a restore.
    target: Target,
    trace: Trace,
}

/// What the app itself put on a device in this session (kept across reconnects): its live
/// mode, the device's default mode, and the colour frames the app wrote or tried to write, plus
/// what the device showed right after switching to the live mode (some load stored colours).
#[derive(Debug, Clone, Default, PartialEq)]
struct Trace {
    live_mode: String,
    /// The device's first mode, where `OpenRGB` usually puts it after a restart.
    default_mode: String,
    wrote: Vec<Vec<Color>>,
}

/// How many distinct frames a [`Trace`] keeps. A session can write thousands (fades), and
/// the device may show any one that got through before a run of failed writes; 512 frames of
/// a full keyboard are about 200 KB.
const TRACE_FRAMES: usize = 512;

/// How far a colour channel the device reports may be from the one the app wrote and still
/// count as the app's: devices round or quantise colours.
const COLOUR_TOLERANCE: u8 = 8;

impl Trace {
    fn wrote(&mut self, colors: &[Color]) {
        if self
            .wrote
            .last()
            .is_some_and(|last| last.as_slice() == colors)
        {
            return;
        }
        if self.wrote.len() == TRACE_FRAMES {
            self.wrote.remove(0);
        }
        self.wrote.push(colors.to_vec());
    }
}

/// Whether two frames match within [`COLOUR_TOLERANCE`] per channel.
fn close(a: &[Color], b: &[Color]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.r.abs_diff(y.r) <= COLOUR_TOLERANCE
                && x.g.abs_diff(y.g) <= COLOUR_TOLERANCE
                && x.b.abs_diff(y.b) <= COLOUR_TOLERANCE
        })
}

/// An empty or all-black buffer: what a device reports after a restart, never a user's choice
/// we could tell apart from that.
fn blank(colors: &[Color]) -> bool {
    colors.iter().all(|c| (c.r, c.g, c.b) == (0, 0, 0))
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
    trace: Trace,
}

impl Stash {
    /// Whether the stash may still be put back on a device that now shows `mode` and `colors`
    /// (`default` is its default mode as just read, if known).
    ///
    /// Losing the user's original lighting is worse than now and then restoring it over a later
    /// change, so the stash is dropped only on positive evidence that the user changed the
    /// lighting since the app let go:
    /// - a mode that is none of the app's live mode, the original mode or the device's default
    ///   mode (where a restarted `OpenRGB` puts it), or
    /// - in the live mode, colours that are none of: empty or all black (a restart), the
    ///   original colours, a frame the app wrote this session (within a small tolerance, for
    ///   devices that round), or what the switch to the live mode loaded. With no frame known
    ///   at all, nothing counts as evidence.
    ///
    /// Known false keep (accepted): a user who sets, in the live mode, exactly the original
    /// colours (or black) gets the original mode back at quit. Audit round 8, finding 4: not
    /// fixed, by design.
    fn still_ours(&self, mode: &str, colors: &[Color], default: Option<&str>) -> bool {
        let t = &self.trace;
        let known_mode = mode == t.live_mode
            || mode == self.saved.mode
            || mode == t.default_mode
            || Some(mode) == default;
        if !known_mode {
            return false;
        }
        // Only the live mode shows the colour buffer; in any other known mode it says nothing.
        mode != t.live_mode
            || blank(colors)
            || colors == self.saved.colors.as_slice()
            || t.wrote.is_empty()
            || t.wrote.iter().any(|w| close(w, colors))
    }
}

/// How long each step of a restore may take: the restore over the live connection, and
/// connecting and restoring again over a fresh one.
const STEP_TIMEOUT: Duration = Duration::from_millis(1500);

/// How long connecting, or taking the device over, may take before the worker gives up and
/// retries. (A quit does not wait for this: an `End` cancels whatever runs; see [`run`].)
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// The pauses before a quit's further attempts to restore a stash over a fresh connection,
/// spread over [`END_BUDGET`] so an `OpenRGB` that is just restarting is still reached.
const STASH_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

/// The most an `End` (quit) may take in all, every restore attempt included. `End` starts at
/// once (it cancels any command in flight), so `App::quit` waits this long plus a margin.
pub const END_BUDGET: Duration = Duration::from_secs(5);

/// The original lighting of `target` after a take-over that read `taken` from the device:
/// an unrestored stash of the same target wins while the device still shows the app's own
/// output (after a failed restore it does), and is dropped when the user has changed the
/// lighting meanwhile. A stash of another target is left alone (it is restored separately).
/// Returns the adopted stash's trace too: the device still shows those frames.
fn original(stash: &mut Option<Stash>, target: &Target, taken: Saved) -> (Saved, Option<Trace>) {
    if stash.as_ref().is_some_and(|s| &s.target == target)
        && let Some(s) = stash.take()
    {
        if s.still_ours(&taken.mode, &taken.colors, None) {
            return (s.saved, Some(s.trace));
        }
        tracing::info!("the lighting was changed since the app let go; keeping it");
    }
    (taken, None)
}

/// When to reconnect after an error, and how many retries have failed in a row.
struct Retry {
    failures: usize,
    at: tokio::time::Instant,
}

pub fn spawn(report: impl Fn(Report) + Send + Sync + 'static) -> mpsc::UnboundedSender<Command> {
    let (tx, rx) = mpsc::unbounded_channel::<Command>();
    tauri::async_runtime::spawn(run(openrgb::Sdk, rx, report));
    tx
}

/// The worker's state between commands.
struct State<L> {
    conn: Option<Connection<L>>,
    /// The last Connect, kept while lighting is wanted (cleared by Disconnect/End).
    target: Option<Target>,
    retry: Option<Retry>,
    /// A device's own lighting not restored yet, kept across reconnects (see `Stash`).
    stash: Option<Stash>,
}

/// The worker loop. Commands run one at a time, except that an `End` (quit) cancels the
/// command in flight (a slow Connect, a stuck frame) and runs at once, so quitting gets its
/// whole [`END_BUDGET`] rather than waiting behind that command. Other commands arriving
/// meanwhile wait their turn; once an `End` is accepted, nothing else runs (see `cancellable`).
async fn run<C: Connector>(
    connector: C,
    mut rx: mpsc::UnboundedReceiver<Command>,
    report: impl Fn(Report),
) {
    let mut st: State<C::Link> = State {
        conn: None,
        target: None,
        retry: None,
        stash: None,
    };
    let mut queue: VecDeque<Command> = VecDeque::new();
    // After an `End` the worker is done: later commands are dropped (another End is still
    // answered, and retries a restore that did not succeed).
    let mut ended = false;
    while let Some((mut cmd, failures)) = next_command(&mut rx, &mut queue, &mut st).await {
        if ended && !matches!(cmd, Command::End { .. }) {
            tracing::debug!("openrgb: ignoring a command after quit");
            continue;
        }
        // Only the newest colour frame matters; skip frames already superseded.
        while matches!(cmd, Command::Apply(_)) {
            match queue.pop_front().or_else(|| rx.try_recv().ok()) {
                Some(next) => cmd = next,
                None => break,
            }
        }
        match &cmd {
            // The stash is settled by `handle`: restored on Disconnect/End and before a
            // Connect to another device, or used as the original for the same device.
            Command::Connect { host, port, device } => {
                st.target = Some((host.clone(), *port, device.clone()));
                st.retry = None;
            }
            Command::Disconnect | Command::End { .. } => {
                st.target = None;
                st.retry = None;
            }
            // While waiting to reconnect there is nothing to apply to.
            Command::Apply(_) if st.retry.is_some() => continue,
            Command::Apply(_) => {}
        }
        let wanted = st.target.is_some();
        let is_end = matches!(cmd, Command::End { .. });
        let work = attempt(
            cmd,
            &connector,
            &mut st.conn,
            &mut st.stash,
            &report,
            failures,
            wanted,
        );
        let outcome = if is_end {
            ended = true;
            queue.clear();
            Some(work.await)
        } else {
            cancellable(work, &mut rx, &mut queue).await
        };
        if let Some(Some(retry)) = outcome
            && wanted
        {
            st.retry = Some(retry);
        }
    }
}

/// Runs `work` while watching the channel: an `End` cancels it and replaces everything queued
/// (nothing queued before a quit may run after it), other commands are queued behind it.
/// `None` if it was cancelled.
async fn cancellable<T>(
    work: impl Future<Output = T>,
    rx: &mut mpsc::UnboundedReceiver<Command>,
    queue: &mut VecDeque<Command>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            done = &mut work => return Some(done),
            next = rx.recv() => match next {
                Some(end @ Command::End { .. }) => {
                    tracing::info!("openrgb: quitting; cancelling the command in flight");
                    if !queue.is_empty() {
                        tracing::info!(dropped = queue.len(), "openrgb: dropping commands queued before quit");
                    }
                    queue.clear();
                    queue.push_back(end);
                    return None;
                }
                Some(other) => queue.push_back(other),
                // The app is gone: let the command finish.
                None => return Some(work.await),
            },
        }
    }
}

/// The next command: queued ones first, else the channel or, while a reconnect is due, a
/// synthetic Connect when its time comes (with the failure count for the backoff).
async fn next_command<L>(
    rx: &mut mpsc::UnboundedReceiver<Command>,
    queue: &mut VecDeque<Command>,
    st: &mut State<L>,
) -> Option<(Command, usize)> {
    loop {
        if let Some(cmd) = queue.pop_front() {
            return Some((cmd, 0));
        }
        let Some(at) = st.retry.as_ref().map(|r| r.at) else {
            return rx.recv().await.map(|c| (c, 0));
        };
        tokio::select! {
            next = rx.recv() => return next.map(|c| (c, 0)),
            () = tokio::time::sleep_until(at) => {
                let failures = st.retry.take().map_or(0, |r| r.failures);
                tracing::info!(attempt = failures + 1, "openrgb: reconnecting");
                if let Some((host, port, device)) = st.target.clone() {
                    return Some((Command::Connect { host, port, device }, failures));
                }
            }
        }
    }
}

/// Runs one command. On failure drops the connection, reports the error, and returns the
/// next retry (`failures` counts earlier failed reconnects, for the backoff; `retrying` says
/// whether one will actually follow).
async fn attempt<C: Connector>(
    cmd: Command,
    connector: &C,
    conn: &mut Option<Connection<C::Link>>,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
    failures: usize,
    retrying: bool,
) -> Option<Retry> {
    let e = handle(cmd, connector, conn, stash, report).await.err()?;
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
            trace: c.trace,
        });
    }
    let delay = BACKOFF[failures.min(BACKOFF.len() - 1)];
    tracing::warn!("openrgb: {e:#}; retrying in {}s", delay.as_secs());
    let message = if retrying {
        format!("{e:#} (reconnecting automatically)")
    } else {
        format!("{e:#}")
    };
    report(Report::Status(
        if e.downcast_ref::<NotResponding>().is_some() {
            DeviceStatus::NotResponding { message }
        } else {
            DeviceStatus::Error {
                message,
                unreachable: e.downcast_ref::<Unreachable>().is_some(),
            }
        },
    ));
    Some(Retry {
        failures: failures + 1,
        at: tokio::time::Instant::now() + delay,
    })
}

/// `fut` within `limit`, or the error "`what` timed out".
async fn bounded<T>(
    limit: Duration,
    what: &str,
    fut: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(limit, fut)
        .await
        .unwrap_or_else(|_| Err(anyhow!("{what} timed out")))
}

async fn handle<C: Connector>(
    cmd: Command,
    connector: &C,
    conn: &mut Option<Connection<C::Link>>,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    match cmd {
        Command::Connect { host, port, device } => {
            connect_device(connector, (host, port, device), conn, stash, report).await?;
        }
        Command::Disconnect => {
            let mut result = end_with_retry(connector, conn, true, stash, report).await;
            *conn = None;
            if result.is_ok() {
                result = restore_stash(connector, stash, report).await;
            }
            report(Report::Status(DeviceStatus::Disabled));
            result?;
        }
        Command::Apply(colors) => {
            if let Some(c) = conn.as_mut().filter(|c| c.saved.is_some()) {
                let colors: Vec<Color> = colors
                    .into_iter()
                    .map(|c| Color::new(c.r, c.g, c.b))
                    .collect();
                c.trace.wrote(&colors);
                bounded(STEP_TIMEOUT, "setting LED colours", c.link.set_leds(colors)).await?;
            }
        }
        Command::End { restore, done } => {
            let work = async {
                let mut result = end_with_retry(connector, conn, restore, stash, report).await;
                // Whatever is left in the stash (quitting during the reconnect backoff, or a
                // failed restore just now) gets a few more tries within the budget.
                if restore {
                    for delay in STASH_RETRY_DELAYS {
                        if stash.is_none() {
                            break;
                        }
                        tokio::time::sleep(delay).await;
                        result = restore_stash(connector, stash, report).await;
                    }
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

/// Connect: restore the previous device, then connect to `target` and take it over.
async fn connect_device<C: Connector>(
    connector: &C,
    target: Target,
    conn: &mut Option<Connection<C::Link>>,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    // Give the previous device its own lighting back before letting go of it; what cannot be
    // restored now is stashed.
    if let Err(e) = end_with_retry(connector, conn, true, stash, report).await {
        tracing::warn!("restoring lighting before reconnect failed: {e:#}");
    }
    *conn = None;
    // Another device's unrestored lighting: one bounded try before moving on.
    if stash.as_ref().is_some_and(|s| s.target != target)
        && let Err(e) = restore_stash(connector, stash, report).await
    {
        tracing::warn!("restoring the previous device's lighting failed: {e:#}");
        *stash = None;
    }
    report(Report::Status(DeviceStatus::Connecting));
    let (link, names) = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(&target))
        .await
        .unwrap_or_else(|_| {
            let (host, port, _) = &target;
            Err(NotResponding(format!(
                "OpenRGB at {host}:{port} is not responding (no answer within {}s)",
                CONNECT_TIMEOUT.as_secs()
            ))
            .into())
        })?;
    report(Report::Names(names));
    // In `conn` before the take-over, so a take-over cut off mid-way (or failing) still leaves
    // its saved state for `attempt` to stash.
    let c = conn.insert(Connection {
        link,
        saved: None,
        target: target.clone(),
        trace: Trace::default(),
    });
    bounded(CONNECT_TIMEOUT, "taking over the device", take_over(c)).await?;
    report_device(c, report);
    if let Some(taken) = c.saved.take() {
        let (saved, inherited) = original(stash, &target, taken);
        c.saved = Some(saved);
        // The frames the app wrote before the reconnect are what the device may still show.
        if let Some(old) = inherited {
            let now = std::mem::replace(&mut c.trace.wrote, old.wrote);
            for frame in &now {
                c.trace.wrote(frame);
            }
        }
    }
    report_connected(c, report);
    Ok(())
}

/// Remembers the device's mode and colours, then switches it to a live per-LED mode. The app
/// drives the lighting from then on, until `End` or `Disconnect` puts the remembered state back.
async fn take_over<L: Link>(c: &mut Connection<L>) -> Result<()> {
    c.saved = None;
    let state = c.link.read_state().await?;
    if state.modes.is_empty() {
        bail!("{} reports no lighting modes.", c.link.name());
    }
    let index = live_mode(&c.link.name(), &state.modes)?;
    let live = state.modes[index].name.clone();
    // Saved before the switch, so a switch that fails or is cut off half-way can still be
    // undone. (Apply only runs after this command, so nothing writes colours in between.)
    tracing::info!(mode = %state.active, "saved lighting state; app drives the lighting now");
    c.saved = Some(Saved {
        colors: state.colors,
        mode: state.active,
    });
    c.trace = Trace {
        live_mode: live.clone(),
        default_mode: state.modes[0].name.clone(),
        wrote: Vec::new(),
    };
    tracing::debug!(mode = %live, "switching to the live per-LED mode");
    c.link.set_mode(&live, true).await?;
    // Some devices load stored colours on the switch: that is the app's doing too. (Unchanged
    // colours are the original, which `still_ours` matches exactly, never with tolerance.)
    let shown = c.link.read_state().await?;
    if c.saved.as_ref().is_some_and(|s| s.colors != shown.colors) {
        c.trace.wrote(&shown.colors);
    }
    Ok(())
}

/// [`end`], and when restoring failed, once more over a fresh connection (the old stream may
/// be out of sync), so the device's own lighting is not lost to one bad reply.
async fn end_with_retry<C: Connector>(
    connector: &C,
    conn: &mut Option<Connection<C::Link>>,
    restore: bool,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    // A stuck connection must not eat the whole quit budget; `end` keeps the saved state
    // until it succeeded, so a cut-off attempt can still be retried.
    let ended = end(conn.as_mut(), restore, report);
    let Err(first) = bounded(STEP_TIMEOUT, "restoring the lighting", ended).await else {
        return Ok(());
    };
    if !restore {
        return Err(first);
    }
    let Some(Connection {
        saved: Some(saved),
        target,
        trace,
        ..
    }) = conn.take()
    else {
        return Err(first);
    };
    tracing::warn!("restoring lighting failed: {first:#}; retrying over a new connection");
    // As in `attempt`: an older unrestored stash of the same device is its real original (a
    // take-over cut short read the app's own colours); never overwrite it.
    if stash.as_ref().is_none_or(|s| s.target != target) {
        *stash = Some(Stash {
            target,
            saved,
            trace,
        });
    }
    restore_stash(connector, stash, report)
        .await
        .map_err(|e| e.context(format!("{first:#}; then restoring over a new connection")))
}

/// Restores a stashed lighting over a fresh connection, each step within [`STEP_TIMEOUT`].
/// On failure the stash is kept.
///
/// The stash stays in place until the restore succeeded (it is copied, never moved out), so
/// this future may be cancelled at any await (an `End` cancelling a Disconnect or Connect)
/// without losing the device's own lighting.
async fn restore_stash<C: Connector>(
    connector: &C,
    stash: &mut Option<Stash>,
    report: &impl Fn(Report),
) -> Result<()> {
    let Some(Stash {
        target,
        saved,
        trace,
    }) = stash.clone()
    else {
        return Ok(());
    };
    let connecting = connector.connect(&target);
    let what = "reconnecting to restore the lighting";
    let (mut link, _) = bounded(STEP_TIMEOUT, what, connecting).await?;
    let now = bounded(STEP_TIMEOUT, "reading the device", link.read_state()).await?;
    if stash.as_ref().is_some_and(|s| {
        !s.still_ours(
            &now.active,
            &now.colors,
            now.modes.first().map(|m| m.name.as_str()),
        )
    }) {
        tracing::info!("the lighting was changed since the app let go; not restoring over it");
        *stash = None;
        return Ok(());
    }
    let mut fresh = Connection {
        link,
        saved: Some(saved),
        target,
        trace,
    };
    let what = "restoring the lighting over a new connection";
    bounded(STEP_TIMEOUT, what, end(Some(&mut fresh), true, report)).await?;
    *stash = None;
    tracing::info!("restored the stashed lighting");
    Ok(())
}

/// Puts the remembered lighting back (if `restore`) and forgets it. On failure the remembered
/// state is kept, so a retry can still restore it.
async fn end<L: Link>(
    conn: Option<&mut Connection<L>>,
    restore: bool,
    report: &impl Fn(Report),
) -> Result<()> {
    let Some(c) = conn else { return Ok(()) };
    let Some(saved) = c.saved.clone() else {
        return Ok(());
    };
    if restore {
        // Colours first, while the device is still in the app's live per-LED mode (writing
        // them there is harmless): OpenRGB keeps one colour buffer per device, and an effect
        // mode does not use or reset it, so this is the only point to put it back.
        c.link.set_leds(saved.colors.clone()).await?;
        // Then the mode, looked up by name in freshly read data.
        let state = c.link.read_state().await?;
        let mode = state.modes.iter().find(|m| m.name == saved.mode);
        if mode.is_some() {
            c.link.set_mode(&saved.mode, false).await?;
        }
        // Some controllers reload stored colours on a mode change; a per-LED mode gets its
        // colours once more. (Never in an effect mode: that can force some devices to static.)
        if mode.is_some_and(|m| m.per_led) {
            c.link.set_leds(saved.colors).await?;
        }
        tracing::info!(mode = %saved.mode, "lighting restored");
    }
    c.saved = None;
    report_device(c, report);
    Ok(())
}

fn report_connected<L: Link>(c: &Connection<L>, report: &impl Fn(Report)) {
    report(Report::Status(DeviceStatus::Connected {
        name: c.link.name(),
        leds: c.link.led_names().len(),
    }));
}

fn report_device<L: Link>(c: &Connection<L>, report: &impl Fn(Report)) {
    report(Report::Device {
        led_names: c.link.led_names(),
    });
}
