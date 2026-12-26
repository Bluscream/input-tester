//! Putting lighting back: over the live connection, over a fresh one for each pending stash,
//! and the retry schedules for a quit and for while the app runs. A child module of `lighting`.

use anyhow::{Result, bail};
use futures_util::future::join_all;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::{sync::Notify, time::Instant};

use super::stash::{
    Phase, Saved, Stash, StashId, Stashes, Trace, already_restored, fit, user_switched_mode,
};
use super::{
    Connection, Connector, DeviceIdent, DeviceState, Driven, END_BUDGET, Link, Report,
    STEP_TIMEOUT, Target, bounded, read_checked, report_device,
};

/// When a quit's first further attempt to restore the pending stashes starts, and the spacing
/// of the ones after it.
const RETRY_FIRST: Duration = Duration::from_millis(250);
const RETRY_GAP: Duration = Duration::from_millis(500);

/// The least an attempt needs to be worth starting (a refused or quickly accepted connection
/// and the writes): attempts keep coming until less than this is left of the quit's budget.
const MIN_ATTEMPT: Duration = Duration::from_millis(750);

/// While the app runs with lighting off, pending stashes (a Disconnect whose restore failed)
/// are retried after these pauses, then every 30 s.
const BACKGROUND_DELAYS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
const BACKGROUND_EVERY: Duration = Duration::from_secs(30);

/// The pause before background retry number `n` (from 0).
pub(super) fn background_delay(n: usize) -> Duration {
    BACKGROUND_DELAYS
        .get(n)
        .copied()
        .unwrap_or(BACKGROUND_EVERY)
}

/// Puts the remembered lighting back over the live connection and forgets it. On failure the
/// remembered state is kept, so a retry can still restore it. Returns what the device was left
/// with.
///
/// This is the connection the app wrote its frames over; only here can a mode the user picked
/// meanwhile be told apart from a restart ([`user_switched_mode`]), and then their choice is
/// left in place.
async fn end<L: Link>(c: &mut Connection<L>) -> Result<Option<Saved>> {
    let Some(saved) = c.saved.clone() else {
        return Ok(None);
    };
    let state = read_checked(&mut c.link).await?;
    let left = if user_switched_mode(&saved, &c.trace, &state) {
        tracing::info!(mode = %state.active, "the user picked another mode; leaving it");
        Saved {
            colors: state.colors,
            mode: state.active,
        }
    } else {
        write_back(&mut c.link, &saved, &c.trace, &state).await?;
        saved
    };
    c.saved = None;
    Ok(Some(left))
}

/// Writes `saved` to a device that is in `state` now.
async fn write_back<L: Link>(
    link: &mut L,
    saved: &Saved,
    trace: &Trace,
    state: &DeviceState,
) -> Result<()> {
    // Fitted to the LEDs the device has now (a restart may have changed the count).
    let colors = fit(&saved.colors, &state.colors);
    let per_led = |name: &str| state.modes.iter().any(|m| m.name == name && m.per_led);
    // Colours first, in a per-LED mode: OpenRGB keeps one colour buffer per device, and an
    // effect mode does not use or reset it, so this puts it back even when the original
    // mode is an effect. Colours are never written in an effect mode (that can force some
    // devices to static): a device that restarted into one is first switched to the app's
    // live per-LED mode, if its buffer needs restoring at all.
    if per_led(&state.active) {
        link.set_leds(colors.clone()).await?;
    } else if colors != state.colors && per_led(&trace.live_mode) {
        link.set_mode(&trace.live_mode, false).await?;
        link.set_leds(colors.clone()).await?;
    }
    if state.modes.iter().any(|m| m.name == saved.mode) {
        link.set_mode(&saved.mode, false).await?;
    }
    // Some controllers reload stored colours on a mode change; a per-LED original gets its
    // colours (again).
    if per_led(&saved.mode) {
        link.set_leds(colors).await?;
    }
    tracing::info!(mode = %saved.mode, "lighting restored");
    Ok(())
}

/// Ends the live session: [`end`] (if `restore`) within [`STEP_TIMEOUT`]. When a restore fails,
/// the connection is dropped (its stream may be out of sync) and its lighting becomes a pending
/// stash, named in the error.
///
/// A lighting put back stays listed while a newer stash is pending that may be the same device's
/// (`stash`, order of restores).
pub(super) async fn end_live<L: Link>(
    conn: &mut Option<Connection<L>>,
    restore: bool,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<(), (anyhow::Error, Option<StashId>)> {
    let Some(c) = conn.as_mut().filter(|c| c.saved.is_some()) else {
        return Ok(());
    };
    if !restore {
        c.saved = None;
        report_device(c, report);
        return Ok(());
    }
    // A stuck connection must not eat the whole quit budget; `end` keeps the saved state
    // until it succeeded, so a cut-off attempt can still be retried.
    match bounded(STEP_TIMEOUT, "restoring the lighting", end(c)).await {
        Ok(left) => {
            let server = c.server();
            if let Some(left) = left
                && stashes.awaits_newer(c.id, &server, &c.device.ident)
            {
                let trace = std::mem::take(&mut c.trace);
                let id = stashes.put(c.id, Stash::new(server, c.device.clone(), left, trace));
                stashes.settle(id);
            }
            // This session's lighting may have been the one a restored entry waited for.
            stashes.forget_done();
            report_device(c, report);
            Ok(())
        }
        Err(error) => {
            let id = conn.take().and_then(|c| {
                let server = c.server();
                c.saved
                    .map(|saved| stashes.put(c.id, Stash::new(server, c.device, saved, c.trace)))
            });
            Err((error, id))
        }
    }
}

/// [`end_live`], and when that fails, one more try over a fresh connection.
pub(super) async fn end_with_retry<C: Connector>(
    connector: &C,
    conn: &mut Option<Connection<C::Link>>,
    restore: bool,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<()> {
    let Err((first, id)) = end_live(conn, restore, stashes, report).await else {
        return Ok(());
    };
    let Some(id) = id else {
        return Err(first);
    };
    tracing::warn!("restoring lighting failed: {first:#}; retrying over a new connection");
    restore_ids(connector, stashes, vec![id], None)
        .await
        .map_err(|e| e.context(format!("{first:#}; then restoring over a new connection")))
}

/// What several restores running at once share.
struct Shared<'a> {
    /// The pending stashes. Locked only between awaits.
    stashes: Mutex<&'a mut Stashes>,
    /// One turn per controller identity, see [`Self::turn`].
    turns: Mutex<Vec<(DeviceIdent, Arc<Turn>)>>,
    /// Quit only: the stashes whose restores may still write.
    active: Mutex<Vec<StashId>>,
    /// Something above changed.
    changed: Notify,
}

type Turn = tokio::sync::Mutex<()>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Shared<'a> {
    fn new(stashes: &'a mut Stashes) -> Self {
        Self {
            stashes: Mutex::new(stashes),
            turns: Mutex::default(),
            active: Mutex::default(),
            changed: Notify::new(),
        }
    }

    fn stashes(&self) -> MutexGuard<'_, &'a mut Stashes> {
        lock(&self.stashes)
    }

    /// Held while reading and writing a controller with this identity. Two stashes can belong
    /// to one device (its server reached under two names); restored at the same time, one would
    /// write colours just after the other switched back to an effect mode. Connecting needs no
    /// turn, so a server that is gone holds nothing up.
    fn turn(&self, device: &DeviceIdent) -> Arc<Turn> {
        let mut turns = lock(&self.turns);
        if let Some((_, turn)) = turns.iter().find(|(d, _)| d == device) {
            return Arc::clone(turn);
        }
        let turn = Arc::<Turn>::default();
        turns.push((device.clone(), Arc::clone(&turn)));
        turn
    }

    /// Whether a newer restore that may be the same device's can still write.
    fn may_be_disturbed(&self, id: StashId) -> bool {
        let newer = self.stashes().relatives(id, false);
        let active = lock(&self.active);
        newer.iter().any(|i| active.contains(i))
    }

    fn finished(&self, id: StashId) {
        lock(&self.active).retain(|i| *i != id);
        self.changed.notify_waiters();
    }
}

/// How long one restore may keep its turn when `due` ones (itself included) may want it: with
/// more than two, stuck ones must leave the rest a chance within the quit's budget. (This also
/// bounds how long a restore waits for its turn.)
fn turn_limit(due: usize) -> Duration {
    let share = STEP_TIMEOUT * 2 / u32::try_from(due.max(2)).unwrap_or(u32::MAX);
    share.max(Duration::from_millis(500))
}

/// Restores one stash over a fresh connection: connecting, and then reading and writing the
/// device, each within [`STEP_TIMEOUT`] and not past `until`. It is kept on failure or
/// cancellation at any await, and, untouched, if it turns out to belong to the device being
/// `driven` (that session's own restore comes first, then this one).
async fn restore_one<C: Connector>(
    connector: &C,
    shared: &Shared<'_>,
    id: StashId,
    driven: Driven<'_>,
    until: Option<Instant>,
) -> Result<()> {
    let within = |limit: Duration| {
        until.map_or(limit, |t| {
            limit.min(t.saturating_duration_since(Instant::now()))
        })
    };
    let stash = {
        let mut stashes = shared.stashes();
        let Some(stash) = stashes.get(id).cloned() else {
            return Ok(());
        };
        stashes.begin(id);
        stash
    };
    let target: Target = (stash.server.0.clone(), stash.server.1, None);
    let connecting = connector.connect(&target, Some(&stash.device));
    let what = "reconnecting to restore the lighting";
    let (mut link, _) = bounded(within(STEP_TIMEOUT), what, connecting).await?;
    // Compared without the server: it may be the same one under another name.
    if driven == Some(&link.known().ident) {
        tracing::info!("pending lighting may be the driven device's; keeping it for later");
        return Ok(());
    }
    shared.stashes().follow(&stash.server, link.known());
    let turn = shared.turn(&link.known().ident);
    let _held = turn.lock().await;
    let Some(stash) = shared.stashes().get(id).cloned() else {
        return Ok(()); // The same controller has an older one.
    };
    let limit = turn_limit(1 + shared.stashes().due_relatives(id));
    let before_write = |now: &DeviceState| {
        let device = &stash.device.ident;
        shared.stashes().disturb(id, &stash.server, device, now);
        shared.changed.notify_waiters();
    };
    let what = "restoring the lighting over a new connection";
    let writing = put_back(&mut link, &stash, before_write);
    bounded(within(limit), what, writing).await?;
    shared.stashes().settle(id);
    shared.changed.notify_waiters();
    Ok(())
}

/// Puts a stash back on its device, unless that already shows it. `before_write` gets what the
/// device shows, just before it is changed.
async fn put_back<L: Link>(
    link: &mut L,
    stash: &Stash,
    before_write: impl FnOnce(&DeviceState),
) -> Result<()> {
    let Stash { saved, trace, .. } = stash;
    let now = read_checked(link).await?;
    if already_restored(saved, trace, &now) {
        tracing::info!("the device already shows its own lighting");
        return Ok(());
    }
    if now.colors.is_empty() && !saved.colors.is_empty() && now.active == saved.mode {
        bail!("{} lists no LEDs yet", link.name());
    }
    before_write(&now);
    write_back(link, saved, trace, &now).await?;
    if now.colors.is_empty() && !saved.colors.is_empty() {
        bail!(
            "{} lists no LEDs yet; only its mode is restored",
            link.name()
        );
    }
    tracing::info!("restored the stashed lighting");
    Ok(())
}

/// One attempt at every pending stash; the first error if any.
pub(super) async fn restore_pending<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    driven: Driven<'_>,
) -> Result<()> {
    let ids = stashes.due();
    restore_ids(connector, stashes, ids, driven).await
}

/// One attempt at the stashes `ids` (those still pending), all at once so a stuck one does not
/// hold up the others; the first error if any. Then once more for older ones whose device that
/// disturbed: each round only disturbs entries older than its own, so this ends.
pub(super) async fn restore_ids<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    mut ids: Vec<StashId>,
    driven: Driven<'_>,
) -> Result<()> {
    let shared = Shared::new(stashes);
    let mut result = Ok(());
    while !ids.is_empty() {
        // Newest first: then the oldest is usually written last at once.
        let attempts = ids
            .iter()
            .rev()
            .map(|id| logged(restore_one(connector, &shared, *id, driven, None)));
        let round = join_all(attempts).await.into_iter().collect();
        result = result.and(round);
        ids = shared.stashes().disturbed();
    }
    result
}

async fn logged(attempt: impl Future<Output = Result<()>>) -> Result<()> {
    attempt
        .await
        .inspect_err(|e| tracing::warn!("restoring a pending stash failed: {e:#}"))
}

/// Tries the pending stashes at once, then again and again until all are restored or the quit's
/// budget (from `started`) cannot fit another attempt. Each stash has its own schedule, so ones
/// that are stuck cost the others nothing. The first error if any is left.
pub(super) async fn quit_retries<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    started: Instant,
) -> Result<()> {
    let ids = stashes.ids();
    let shared = Shared::new(stashes);
    lock(&shared.active).clone_from(&ids);
    // Newest first, as in `restore_ids`.
    let attempts = ids.into_iter().rev().map(async |id| {
        let result = quit_one(connector, &shared, id, started).await;
        shared.finished(id);
        result
    });
    join_all(attempts).await.into_iter().collect()
}

/// The quit's restores of one stash.
///
/// Further attempts are planned [`RETRY_FIRST`] in and then every [`RETRY_GAP`], each starting
/// at its point or when the previous one ended, whichever is later; the last starts no later
/// than the deadline minus [`MIN_ATTEMPT`]. So a server that comes back at any time until then
/// is reached, and the worker still replies within [`END_BUDGET`] (the caller bounds it).
///
/// Once restored, it waits as long as a newer one may still be written to the same device, and
/// is then restored again. To leave time for that, a stash with older relatives has a deadline
/// [`MIN_ATTEMPT`] earlier.
async fn quit_one<C: Connector>(
    connector: &C,
    shared: &Shared<'_>,
    id: StashId,
    started: Instant,
) -> Result<()> {
    let mut point = started + RETRY_FIRST;
    loop {
        // Before looking, so no change is missed.
        let changed = shared.changed.notified();
        let phase = shared.stashes().phase(id);
        match phase {
            Some(Phase::Settled) if shared.may_be_disturbed(id) => {
                changed.await;
                continue;
            }
            None | Some(Phase::Settled) => return Ok(()),
            Some(Phase::Due | Phase::Disturbed) => {}
        }
        let mut deadline = started + END_BUDGET;
        if !shared.stashes().relatives(id, true).is_empty() {
            deadline -= MIN_ATTEMPT;
        }
        let attempt = restore_one(connector, shared, id, None, Some(deadline));
        if let Err(e) = logged(attempt).await {
            let at = point.max(Instant::now());
            if at > deadline - MIN_ATTEMPT {
                return Err(e);
            }
            tokio::time::sleep_until(at).await;
            point += RETRY_GAP;
        }
    }
}
