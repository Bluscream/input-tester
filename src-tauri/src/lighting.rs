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
#[path = "lighting_restore.rs"]
mod restore;
#[path = "lighting_stash.rs"]
mod stash;

use stash::{DeviceIdent, Known, Saved, Server, Stash, StashId, Stashes, Trace};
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
    /// Exactly which controller this is, and what else the server listed with it.
    fn known(&self) -> &Known;
    /// Which controller answered the last [`Self::read_state`]. SDK servers before protocol 6
    /// address controllers by their place in the list, so after a rescan it can be another one
    /// than [`Self::known`].
    fn answered_as(&self) -> DeviceIdent;
    /// Whether the server addresses controllers by their place in the list (see
    /// [`Self::answered_as`]), so that a write can reach another one after a rescan.
    fn is_by_index(&self) -> bool;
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

/// [`Link::read_state`], refused if another controller answered: nothing may be saved from it or
/// written to it. (The connection is dropped then, and the right one looked up again.)
async fn read_checked<L: Link>(link: &mut L) -> Result<DeviceState> {
    let state = link.read_state().await?;
    let (now, want) = (link.answered_as(), &link.known().ident);
    if now != *want {
        bail!(
            "{:?} at {:?} answered instead of {:?} at {:?}: the device list changed",
            now.name,
            now.location,
            want.name,
            want.location
        );
    }
    Ok(state)
}

/// Every `OpenRGB` device's USB vendor id, product id and name.
type Names = Vec<(u16, u16, String)>;

/// Opens [`Link`]s; also returns every device's USB ids and name, for naming input devices.
trait Connector: Send + Sync {
    type Link: Link;
    /// Connects to the server of `target` and picks its device: `exact` if given (a restore),
    /// else the target's device name, else the first keyboard.
    fn connect(
        &self,
        target: &Target,
        exact: Option<&Known>,
    ) -> impl Future<Output = Result<(Self::Link, Names)>> + Send;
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
    /// Which lighting `saved` is, and how old (see `stash`, order of restores).
    id: StashId,
    /// Host, port and device name it was made with.
    target: Target,
    /// The controller it drives, for a restore over a fresh connection.
    device: Known,
    trace: Trace,
}

/// The device a live session drives: no pending stash is written to it.
type Driven<'a> = Option<&'a DeviceIdent>;

impl<L> Connection<L> {
    fn server(&self) -> Server {
        (self.target.0.clone(), self.target.1)
    }
}

/// Host, port and device name of a connection.
type Target = (String, u16, Option<String>);

/// How long each step of a restore may take: the restore over the live connection, and
/// connecting and restoring again over a fresh one.
const STEP_TIMEOUT: Duration = Duration::from_millis(1500);

/// How long connecting, or taking the device over, may take before the worker gives up and
/// retries. (A quit does not wait for this: an `End` cancels whatever runs; see [`run`].)
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// The most an `End` (quit) may take in all, every restore attempt included. `End` starts at
/// once (it cancels any command in flight), so `App::quit` waits this long plus a margin.
pub const END_BUDGET: Duration = Duration::from_secs(5);

/// When to reconnect after an error, and how many retries have failed in a row.
struct Retry {
    failures: usize,
    at: tokio::time::Instant,
}

/// When to retry the pending stashes while lighting is off, and how many tries came before.
struct Background {
    tries: usize,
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
    /// Devices' own lighting not restored yet, one per controller (see `stash`).
    stashes: Stashes,
    background: Option<Background>,
}

/// What the worker does next.
enum Next {
    Cmd(Command, usize),
    /// Retry the pending stashes (lighting is off; see [`Background`]).
    RetryStashes,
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
        stashes: Stashes::default(),
        background: None,
    };
    let mut queue: VecDeque<Command> = VecDeque::new();
    // After an `End` the worker is done: later commands are dropped (another End is still
    // answered, and retries a restore that did not succeed).
    let mut ended = false;
    while let Some(next) = next_command(&mut rx, &mut queue, &mut st).await {
        let (mut cmd, failures) = match next {
            Next::Cmd(cmd, failures) => (cmd, failures),
            Next::RetryStashes => {
                let tries = st.background.take().map_or(0, |b| b.tries);
                let work = restore::restore_pending(&connector, &mut st.stashes, None);
                let _ = cancellable(work, &mut rx, &mut queue).await;
                if !st.stashes.is_empty() && st.target.is_none() && !ended {
                    st.background = Some(Background {
                        tries: tries + 1,
                        at: tokio::time::Instant::now() + restore::background_delay(tries + 1),
                    });
                }
                continue;
            }
        };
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
            // The stashes are settled by `handle`: each adopted when its own controller is
            // taken over again, or restored on Disconnect/End (and tried after a Connect).
            Command::Connect { host, port, device } => {
                st.target = Some((host.clone(), *port, device.clone()));
                st.retry = None;
                st.background = None;
            }
            Command::Disconnect | Command::End { .. } => {
                st.target = None;
                st.retry = None;
                st.background = None;
            }
            // While waiting to reconnect there is nothing to apply to.
            Command::Apply(_) if st.retry.is_some() => continue,
            Command::Apply(_) => {}
        }
        let wanted = st.target.is_some();
        let is_end = matches!(cmd, Command::End { .. });
        let is_disconnect = matches!(cmd, Command::Disconnect);
        let work = attempt(
            cmd,
            &connector,
            &mut st.conn,
            &mut st.stashes,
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
        // A Disconnect whose restore failed: keep trying while the app runs.
        if is_disconnect && !st.stashes.is_empty() {
            st.background = Some(Background {
                tries: 0,
                at: tokio::time::Instant::now() + restore::background_delay(0),
            });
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

/// The next thing to do: queued commands first, else the channel, a synthetic Connect when a
/// reconnect is due (with the failure count for the backoff), or a background stash retry.
async fn next_command<L>(
    rx: &mut mpsc::UnboundedReceiver<Command>,
    queue: &mut VecDeque<Command>,
    st: &mut State<L>,
) -> Option<Next> {
    loop {
        if let Some(cmd) = queue.pop_front() {
            return Some(Next::Cmd(cmd, 0));
        }
        let retry_at = st.retry.as_ref().map(|r| r.at);
        let background_at = st.background.as_ref().map(|b| b.at);
        // Placeholder for a timer that is switched off (its branch is disabled).
        let never = tokio::time::Instant::now() + Duration::from_hours(24);
        tokio::select! {
            next = rx.recv() => return next.map(|c| Next::Cmd(c, 0)),
            () = tokio::time::sleep_until(retry_at.unwrap_or(never)), if retry_at.is_some() => {
                let failures = st.retry.take().map_or(0, |r| r.failures);
                tracing::info!(attempt = failures + 1, "openrgb: reconnecting");
                if let Some((host, port, device)) = st.target.clone() {
                    return Some(Next::Cmd(Command::Connect { host, port, device }, failures));
                }
            }
            () = tokio::time::sleep_until(background_at.unwrap_or(never)), if background_at.is_some() => {
                return Some(Next::RetryStashes);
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
    stashes: &mut Stashes,
    report: &impl Fn(Report),
    failures: usize,
    retrying: bool,
) -> Option<Retry> {
    let e = handle(cmd, connector, conn, stashes, report).await.err()?;
    if let Some(unsupported) = e.downcast_ref::<NoLiveMode>() {
        // Nothing was changed on the device; let it go and wait for the next Reload. Pending
        // stashes stay, to be restored on quit.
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
    // original lighting as this controller's pending stash (an older one of the same
    // controller is kept instead: it is the real original).
    if let Some(c) = conn.take() {
        let server = c.server();
        if let Some(saved) = c.saved {
            stashes.put(c.id, Stash::new(server, c.device, saved, c.trace));
        }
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
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<()> {
    match cmd {
        Command::Connect { host, port, device } => {
            connect_device(connector, (host, port, device), conn, stashes, report).await?;
        }
        Command::Disconnect => {
            // Other controllers' pending stashes get a try too; this device's own, if its
            // restore fails now, is retried later while the app runs (see `Background`).
            let others = stashes.due();
            let mut result = restore::end_with_retry(connector, conn, true, stashes, report).await;
            *conn = None;
            let rest = restore::restore_ids(connector, stashes, others, None).await;
            if result.is_ok() {
                result = rest;
            }
            report(Report::Status(DeviceStatus::Disabled));
            result?;
        }
        // Frames are written in whatever mode the device is in: the app owns the device in
        // its live mode for the session, and a mode switched from outside mid-session is not
        // supported (reading the state for every frame would halve the frame rate). Such a
        // switch is still noticed at quit on the live connection (`user_switched_mode`).
        //
        // Servers before SDK protocol 6 address controllers by list position, and openrgb2 does
        // not pass on their "device list changed" notice. There each frame is preceded by a check
        // of who answers, so after a rescan no other device is painted. What remains is a rescan
        // in the moment between that answer and the write.
        Command::Apply(colors) => {
            if let Some(c) = conn.as_mut().filter(|c| c.saved.is_some()) {
                let colors: Vec<Color> = colors
                    .into_iter()
                    .map(|c| Color::new(c.r, c.g, c.b))
                    .collect();
                c.trace.wrote(&colors);
                let write = async {
                    if c.link.is_by_index() {
                        read_checked(&mut c.link).await?;
                    }
                    c.link.set_leds(colors).await
                };
                bounded(STEP_TIMEOUT, "setting LED colours", write).await?;
            }
        }
        Command::End { restore, done } => {
            let started = tokio::time::Instant::now();
            let work = async {
                let result = restore::end_live(conn, restore, stashes, report).await;
                // Every pending stash (this device's after a failed restore just now, others
                // left from switching devices while OpenRGB was down) gets tries within the
                // budget.
                if restore && !stashes.is_empty() {
                    restore::quit_retries(connector, stashes, started).await
                } else {
                    result.map_err(|(e, _)| e)
                }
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

/// Connect: restore the previous device, then connect to `target` and take it over (adopting
/// its own pending stash), then try once to restore any other controller's pending stash.
async fn connect_device<C: Connector>(
    connector: &C,
    target: Target,
    conn: &mut Option<Connection<C::Link>>,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<()> {
    // Give the previous device its own lighting back before letting go of it; what cannot be
    // restored now stays pending as that controller's stash.
    if let Err(e) = restore::end_with_retry(connector, conn, true, stashes, report).await {
        tracing::warn!("restoring lighting before reconnect failed: {e:#}");
    }
    *conn = None;
    report(Report::Status(DeviceStatus::Connecting));
    let (link, names) = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(&target, None))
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
    let device = link.known().clone();
    let id = stashes.new_id();
    let c = conn.insert(Connection {
        link,
        saved: None,
        id,
        target,
        device,
        trace: Trace::default(),
    });
    // First, so what this take-over saves never becomes a second stash of a re-plugged device.
    stashes.follow(&c.server(), &c.device);
    bounded(
        CONNECT_TIMEOUT,
        "taking over the device",
        take_over(c, stashes),
    )
    .await?;
    report_device(c, report);
    if let Some(taken) = c.saved.take() {
        let adopted = stashes.adopt(c.id, &c.server(), &c.device.ident, taken);
        c.saved = Some(adopted.saved);
        c.id = adopted.id;
        if let Some(old) = adopted.trace {
            c.trace.inherit(&old);
        }
    }
    report_connected(c, report);
    // Other controllers' pending lighting: one try each now; what fails stays pending, and so
    // does whatever turns out to belong to the device driven from here on.
    let driven = Some(&c.device.ident);
    if !stashes.is_empty()
        && let Err(e) = restore::restore_pending(connector, stashes, driven).await
    {
        tracing::info!("a pending stash is still not restored: {e:#}");
    }
    Ok(())
}

/// Remembers the device's mode and colours, then switches it to a live per-LED mode. The app
/// drives the lighting from then on, until `End` or `Disconnect` puts the remembered state back.
async fn take_over<L: Link>(c: &mut Connection<L>, stashes: &mut Stashes) -> Result<()> {
    c.saved = None;
    let state = read_checked(&mut c.link).await?;
    if state.modes.is_empty() {
        bail!("{} reports no lighting modes.", c.link.name());
    }
    let index = live_mode(&c.link.name(), &state.modes)?;
    let live = state.modes[index].name.clone();
    // Lighting put back earlier under another host name may be this device's: due again.
    stashes.disturb(c.id, &c.server(), &c.device.ident, &state);
    // Saved before the switch, so a switch that fails or is cut off half-way can still be
    // undone. (Apply only runs after this command, so nothing writes colours in between.)
    tracing::info!(mode = %state.active, "saved lighting state; app drives the lighting now");
    c.saved = Some(Saved {
        colors: state.colors,
        mode: state.active,
    });
    c.trace = Trace::new(live.clone(), state.modes[0].name.clone());
    tracing::debug!(mode = %live, "switching to the live per-LED mode");
    c.link.set_mode(&live, true).await?;
    // Some devices load stored colours on the switch: that is the app's doing too. (Unchanged
    // colours are the original.)
    let shown = read_checked(&mut c.link).await?;
    if c.saved.as_ref().is_some_and(|s| s.colors != shown.colors) {
        c.trace.wrote(&shown.colors);
    }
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
