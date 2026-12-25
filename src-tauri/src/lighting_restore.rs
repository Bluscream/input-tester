//! Putting lighting back: over the live connection, over a fresh one for each pending stash,
//! and the retry schedules for a quit and for while the app runs. A child module of `lighting`.

use anyhow::Result;
use openrgb2::Color;
use std::time::Duration;
use tokio::time::Instant;

use super::stash::{Stash, StashKey, Stashes, close, fit, user_switched_mode};
use super::{
    Connection, Connector, END_BUDGET, Link, Report, STEP_TIMEOUT, Target, bounded, report_device,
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

/// Puts the remembered lighting back (if `restore`) and forgets it. On failure the remembered
/// state is kept, so a retry can still restore it.
///
/// `live`: this is the connection the app wrote its frames over; only there can a mode the
/// user picked meanwhile be told apart from a restart ([`user_switched_mode`]), and then their
/// choice is left in place.
pub(super) async fn end<L: Link>(
    conn: Option<&mut Connection<L>>,
    restore: bool,
    live: bool,
    report: &impl Fn(Report),
) -> Result<()> {
    let Some(c) = conn else { return Ok(()) };
    let Some(saved) = c.saved.clone() else {
        return Ok(());
    };
    if restore {
        let state = c.link.read_state().await?;
        if live && user_switched_mode(&saved, &c.trace, &state) {
            tracing::info!(mode = %state.active, "the user picked another mode; leaving it");
            c.saved = None;
            report_device(c, report);
            return Ok(());
        }
        // Fitted to the LEDs the device has now (a restart may have changed the count).
        let colors = fit(&saved.colors, &state.colors);
        let per_led = |name: &str| state.modes.iter().any(|m| m.name == name && m.per_led);
        // Colours first, in a per-LED mode: OpenRGB keeps one colour buffer per device, and an
        // effect mode does not use or reset it, so this puts it back even when the original
        // mode is an effect. Colours are never written in an effect mode (that can force some
        // devices to static): a device that restarted into one is first switched to the app's
        // live per-LED mode, if its buffer needs restoring at all.
        if per_led(&state.active) {
            c.link.set_leds(colors.clone()).await?;
        } else if colors != state.colors && per_led(&c.trace.live_mode) {
            c.link.set_mode(&c.trace.live_mode, false).await?;
            c.link.set_leds(colors.clone()).await?;
        }
        if state.modes.iter().any(|m| m.name == saved.mode) {
            c.link.set_mode(&saved.mode, false).await?;
        }
        // Some controllers reload stored colours on a mode change; a per-LED original gets its
        // colours (again).
        if per_led(&saved.mode) {
            c.link.set_leds(colors).await?;
        }
        tracing::info!(mode = %saved.mode, "lighting restored");
    }
    c.saved = None;
    report_device(c, report);
    Ok(())
}

/// [`end`] over the live connection, and when that fails, its lighting becomes a pending stash
/// and is restored once more over a fresh connection (the old stream may be out of sync).
pub(super) async fn end_with_retry<C: Connector>(
    connector: &C,
    conn: &mut Option<Connection<C::Link>>,
    restore: bool,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<()> {
    // A stuck connection must not eat the whole quit budget; `end` keeps the saved state
    // until it succeeded, so a cut-off attempt can still be retried.
    let ended = end(conn.as_mut(), restore, true, report);
    let Err(first) = bounded(STEP_TIMEOUT, "restoring the lighting", ended).await else {
        return Ok(());
    };
    if !restore {
        return Err(first);
    }
    let Some(c) = conn.take() else {
        return Err(first);
    };
    let server = c.server();
    let Some(saved) = c.saved else {
        return Err(first);
    };
    tracing::warn!("restoring lighting failed: {first:#}; retrying over a new connection");
    let stash = Stash {
        server,
        device: c.device,
        saved,
        trace: c.trace,
    };
    let key = stash.key();
    stashes.put(stash);
    restore_one(connector, stashes, &key, report)
        .await
        .map_err(|e| e.context(format!("{first:#}; then restoring over a new connection")))
}

/// Restores the stash of one controller over a fresh connection, each step within
/// [`STEP_TIMEOUT`]. On success it is removed; on failure (or cancellation at any await) it is
/// kept, never moved out before it was restored.
///
/// A device that already shows the saved lighting counts as restored: an earlier attempt's
/// slow write may have landed after that attempt timed out.
pub(super) async fn restore_one<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    key: &StashKey,
    report: &impl Fn(Report),
) -> Result<()> {
    let Some(stash) = stashes.get(key).cloned() else {
        return Ok(());
    };
    let target: Target = (stash.server.0.clone(), stash.server.1, None);
    let connecting = connector.connect(&target, Some(&stash.device));
    let what = "reconnecting to restore the lighting";
    let (mut link, _) = bounded(STEP_TIMEOUT, what, connecting).await?;
    let now = bounded(STEP_TIMEOUT, "reading the device", link.read_state()).await?;
    if shows(
        &now.active,
        &now.colors,
        &stash.saved.mode,
        &stash.saved.colors,
    ) {
        stashes.remove(key);
        tracing::info!("the device already shows its own lighting");
        return Ok(());
    }
    let device = link.ident();
    let mut fresh = Connection {
        link,
        saved: Some(stash.saved),
        target,
        device,
        trace: stash.trace,
    };
    let what = "restoring the lighting over a new connection";
    bounded(
        STEP_TIMEOUT,
        what,
        end(Some(&mut fresh), true, false, report),
    )
    .await?;
    stashes.remove(key);
    tracing::info!("restored the stashed lighting");
    Ok(())
}

/// Whether a device showing `mode` and `colors` already shows `saved_mode` and `saved`.
fn shows(mode: &str, colors: &[Color], saved_mode: &str, saved: &[Color]) -> bool {
    mode == saved_mode && close(&fit(saved, colors), colors)
}

/// One attempt at every pending stash; the first error if any is left.
pub(super) async fn restore_pending<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
) -> Result<()> {
    let keys = stashes.keys();
    restore_keys(connector, stashes, &keys, report).await
}

/// One attempt at the pending stashes of `keys` (those still pending); the first error if any.
pub(super) async fn restore_keys<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    keys: &[StashKey],
    report: &impl Fn(Report),
) -> Result<()> {
    let mut result = Ok(());
    for key in keys {
        let key = key.clone();
        if let Err(e) = restore_one(connector, stashes, &key, report).await {
            tracing::warn!(device = %key.1.name, "restoring a pending stash failed: {e:#}");
            if result.is_ok() {
                result = Err(e);
            }
        }
    }
    result
}

/// Retries the pending stashes until all are restored or the quit's budget (from `started`)
/// cannot fit another attempt.
///
/// Attempts are planned [`RETRY_FIRST`] in and then every [`RETRY_GAP`], each starting at its
/// point or when the previous one ended, whichever is later; the last starts no later than the
/// deadline minus [`MIN_ATTEMPT`]. So a server that comes back at any time until then is
/// reached, and the worker still replies within [`END_BUDGET`] (the caller bounds it).
pub(super) async fn quit_retries<C: Connector>(
    connector: &C,
    stashes: &mut Stashes,
    report: &impl Fn(Report),
    started: Instant,
    mut result: Result<()>,
) -> Result<()> {
    let last_start = started + END_BUDGET - MIN_ATTEMPT;
    let mut point = started + RETRY_FIRST;
    while !stashes.is_empty() {
        let at = point.max(Instant::now());
        if at > last_start {
            break;
        }
        tokio::time::sleep_until(at).await;
        result = restore_pending(connector, stashes, report).await;
        point += RETRY_GAP;
    }
    result
}
