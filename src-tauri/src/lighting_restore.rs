//! Putting lighting back: over the live connection, over a fresh one for each pending stash,
//! and the retry schedules for a quit and for while the app runs. A child module of `lighting`.

use anyhow::Result;
use futures_util::future::join_all;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

use super::stash::{
    Saved, Stash, StashId, Stashes, Trace, already_restored, fit, user_switched_mode,
};
use super::{
    Connection, Connector, DeviceState, Driven, END_BUDGET, Link, Report, STEP_TIMEOUT, Target,
    bounded, report_device,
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

/// Puts the remembered lighting back over the live connection (if `restore`) and forgets it. On
/// failure the remembered state is kept, so a retry can still restore it.
///
/// This is the connection the app wrote its frames over; only here can a mode the user picked
/// meanwhile be told apart from a restart ([`user_switched_mode`]), and then their choice is
/// left in place.
async fn end<L: Link>(
    c: &mut Connection<L>,
    restore: bool,
    report: &impl Fn(Report),
) -> Result<()> {
    let Some(saved) = c.saved.clone() else {
        return Ok(());
    };
    if restore {
        let state = c.link.read_state().await?;
        if user_switched_mode(&saved, &c.trace, &state) {
            tracing::info!(mode = %state.active, "the user picked another mode; leaving it");
        } else {
            write_back(&mut c.link, &saved, &c.trace, &state).await?;
        }
    }
    c.saved = None;
    report_device(c, report);
    Ok(())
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

/// [`end`] within [`STEP_TIMEOUT`]. When a restore fails, the connection is dropped (its stream
/// may be out of sync) and its lighting becomes a pending stash, named in the error.
pub(super) async fn end_live<L: Link>(
    conn: &mut Option<Connection<L>>,
    restore: bool,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<(), (anyhow::Error, Option<StashId>)> {
    let Some(c) = conn.as_mut() else {
        return Ok(());
    };
    // A stuck connection must not eat the whole quit budget; `end` keeps the saved state
    // until it succeeded, so a cut-off attempt can still be retried.
    let ended = end(c, restore, report);
    let Err(error) = bounded(STEP_TIMEOUT, "restoring the lighting", ended).await else {
        return Ok(());
    };
    if !restore {
        return Err((error, None));
    }
    let id = conn.take().and_then(|c| {
        let server = c.server();
        c.saved.map(|saved| {
            stashes.put(Stash {
                server,
                device: c.device,
                saved,
                trace: c.trace,
            })
        })
    });
    Err((error, id))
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
    restore_ids(connector, stashes, &[id], None)
        .await
        .map_err(|e| e.context(format!("{first:#}; then restoring over a new connection")))
}

/// The pending stashes while several restores run at once. Locked only between awaits.
type Shared<'a> = Mutex<&'a mut Stashes>;

fn lock<'g, 'a>(stashes: &'g Shared<'a>) -> MutexGuard<'g, &'a mut Stashes> {
    stashes.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Restores one stash over a fresh connection, each step within [`STEP_TIMEOUT`]. On success it
/// is removed; on failure (or cancellation at any await) it is kept, never moved out before it
/// was restored. So it is, untouched, if it turns out to belong to the device being `driven`
/// (that session's own restore comes first, then this one).
async fn restore_one<C: Connector>(
    connector: &C,
    stashes: &Shared<'_>,
    id: StashId,
    driven: Driven<'_>,
) -> Result<()> {
    let Some(stash) = lock(stashes).get(id).cloned() else {
        return Ok(());
    };
    let target: Target = (stash.server.0.clone(), stash.server.1, None);
    let connecting = connector.connect(&target, Some(&stash.device));
    let what = "reconnecting to restore the lighting";
    let (mut link, _) = bounded(STEP_TIMEOUT, what, connecting).await?;
    // Compared without the server: it may be the same one under another name.
    if driven == Some(&link.known().ident) {
        tracing::info!("pending lighting may be the driven device's; keeping it for later");
        return Ok(());
    }
    {
        let mut stashes = lock(stashes);
        stashes.follow(&stash.server, link.known());
        if stashes.get(id).is_none() {
            return Ok(()); // The same controller has an older one.
        }
    }
    let now = bounded(STEP_TIMEOUT, "reading the device", link.read_state()).await?;
    if already_restored(&stash.saved, &stash.trace, &now) {
        tracing::info!("the device already shows its own lighting");
    } else {
        let writing = write_back(&mut link, &stash.saved, &stash.trace, &now);
        let what = "restoring the lighting over a new connection";
        bounded(STEP_TIMEOUT, what, writing).await?;
    }
    lock(stashes).remove(id);
    tracing::info!("restored the stashed lighting");
    Ok(())
}

/// One attempt at every pending stash; the first error if any.
pub(super) async fn restore_pending<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    driven: Driven<'_>,
) -> Result<()> {
    let ids = stashes.ids();
    restore_ids(connector, stashes, &ids, driven).await
}

/// One attempt at the stashes `ids` (those still pending), all at once so a stuck one does not
/// hold up the others; the first error if any.
pub(super) async fn restore_ids<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    ids: &[StashId],
    driven: Driven<'_>,
) -> Result<()> {
    let shared = Mutex::new(stashes);
    let attempts = ids
        .iter()
        .map(|id| logged(restore_one(connector, &shared, *id, driven)));
    join_all(attempts).await.into_iter().collect()
}

async fn logged(attempt: impl Future<Output = Result<()>>) -> Result<()> {
    attempt
        .await
        .inspect_err(|e| tracing::warn!("restoring a pending stash failed: {e:#}"))
}

/// Tries the pending stashes at once, then again and again until all are restored or the quit's
/// budget (from `started`) cannot fit another attempt. Each stash has its own schedule, so ones
/// that are stuck cost the others nothing. The first error if any is left.
///
/// Further attempts are planned [`RETRY_FIRST`] in and then every [`RETRY_GAP`], each starting
/// at its point or when the previous one ended, whichever is later; the last starts no later
/// than the deadline minus [`MIN_ATTEMPT`]. So a server that comes back at any time until then
/// is reached, and the worker still replies within [`END_BUDGET`] (the caller bounds it).
pub(super) async fn quit_retries<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    started: Instant,
) -> Result<()> {
    let ids = stashes.ids();
    let shared = Mutex::new(stashes);
    let last_start = started + END_BUDGET - MIN_ATTEMPT;
    let attempts = ids.into_iter().map(async |id| {
        let mut point = started + RETRY_FIRST;
        loop {
            let result = logged(restore_one(connector, &shared, id, None)).await;
            let at = point.max(Instant::now());
            if result.is_ok() || at > last_start {
                return result;
            }
            tokio::time::sleep_until(at).await;
            point += RETRY_GAP;
        }
    });
    join_all(attempts).await.into_iter().collect()
}
