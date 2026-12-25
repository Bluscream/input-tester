//! The saved lighting of a device and when it may be put back. A child module of `lighting`.
//!
//! **Design principle.** A false drop loses the user's own lighting for good; a false keep
//! only puts their old lighting back at quit, which they can redo. So the stash is kept unless
//! there is positive evidence that the user changed the lighting, and false keeps are
//! documented rather than chased (see [`Stash::still_ours`]).

use std::collections::{HashSet, VecDeque};

use openrgb2::Color;

use super::Target;

/// Lighting state from before the test.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Saved {
    pub colors: Vec<Color>,
    pub mode: String,
}

/// Exactly which controller on a server: what a restore must target, so it never lands on
/// whatever "the first keyboard" is at the time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct DeviceIdent {
    pub name: String,
    pub location: String,
    pub serial: String,
}

/// What the app itself put on a device in this session (kept across reconnects): its live
/// mode, the device's default mode, and the distinct colour frames the app wrote or tried to
/// write, plus what the device showed right after switching to the live mode.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Trace {
    pub live_mode: String,
    /// The device's first mode, where `OpenRGB` usually puts it after a restart.
    pub default_mode: String,
    frames: VecDeque<Vec<Color>>,
    seen: HashSet<Vec<Color>>,
}

/// How many distinct frames a [`Trace`] keeps (oldest out first). A session can write
/// thousands (fades); 512 frames of a full keyboard are about 200 KB.
pub(super) const TRACE_FRAMES: usize = 512;

/// How far a colour channel the device reports may be from the one the app wrote and still
/// count as the app's. Devices quantise: a 4-bit channel truncated loses up to 15 (203 reads
/// back as 192), rounded up to 8; ±16 covers both for any depth of 4 bits or more. The cost is a
/// wider false keep (colours within 16 of an app frame), which the design principle accepts.
pub(super) const COLOUR_TOLERANCE: u8 = 16;

impl Trace {
    pub fn new(live_mode: String, default_mode: String) -> Self {
        Self {
            live_mode,
            default_mode,
            ..Self::default()
        }
    }

    /// Records a frame the app wrote or tried to write; a frame already known is not added
    /// again (alternating frames do not push older ones out).
    pub fn wrote(&mut self, colors: &[Color]) {
        if self.seen.contains(colors) {
            return;
        }
        if self.frames.len() == TRACE_FRAMES
            && let Some(oldest) = self.frames.pop_front()
        {
            self.seen.remove(&oldest);
        }
        self.frames.push_back(colors.to_vec());
        self.seen.insert(colors.to_vec());
    }

    /// Adds `older` session's frames before this one's (a take-over that adopted a stash).
    pub fn inherit(&mut self, older: &Self) {
        let newer: Vec<Vec<Color>> = self.frames.drain(..).collect();
        self.seen.clear();
        for frame in older.frames.iter().chain(newer.iter()) {
            self.wrote(frame);
        }
    }

    #[cfg(test)]
    pub fn frames(&self) -> impl Iterator<Item = &Vec<Color>> {
        self.frames.iter()
    }

    fn shows_a_frame(&self, colors: &[Color]) -> bool {
        self.frames.iter().any(|f| close(f, colors))
    }
}

/// Whether two frames match within [`COLOUR_TOLERANCE`] per channel.
pub(super) fn close(a: &[Color], b: &[Color]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.r.abs_diff(y.r) <= COLOUR_TOLERANCE
                && x.g.abs_diff(y.g) <= COLOUR_TOLERANCE
                && x.b.abs_diff(y.b) <= COLOUR_TOLERANCE
        })
}

/// An empty or all-black buffer.
fn blank(colors: &[Color]) -> bool {
    colors.iter().all(|c| (c.r, c.g, c.b) == (0, 0, 0))
}

/// `colors` fitted to a device that now has `leds` LEDs: cut off, or the extra LEDs keep what
/// they show (`current`). After a restart that changed the LED count, the mode and whatever
/// LEDs still map are restored.
pub(super) fn fit(colors: &[Color], current: &[Color]) -> Vec<Color> {
    (0..current.len())
        .map(|i| colors.get(i).copied().unwrap_or(current[i]))
        .collect()
}

/// A device's own lighting that is not restored yet, kept while there is no connection to
/// restore it through (after an error, during the reconnect backoff).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Stash {
    pub target: Target,
    /// The controller it belongs to: restores go there, never to a re-resolved "first keyboard".
    pub device: DeviceIdent,
    pub saved: Saved,
    pub trace: Trace,
}

impl Stash {
    /// Whether the stash may still be put back on a device that now shows `mode` and `colors`
    /// (`default` is its default mode as just read, if known).
    ///
    /// A stash only exists after something went wrong (a lost connection, a failed write, a
    /// reconnect backoff), and that is exactly when `OpenRGB` may have restarted: a restart can
    /// put the device in its default or stored mode with any buffer, and change its LED count.
    /// So only this counts as evidence of a user change, and drops the stash:
    /// - a mode that is none of the live mode, the original mode or the default mode, while the
    ///   colour buffer still shows the app's frames (or the original colours): the user picked
    ///   another mode in the same `OpenRGB` session. With a fresh buffer it was a restart into
    ///   a stored mode, and the stash is kept.
    ///
    /// Everything else keeps it: a changed LED count, any known mode, and in the live mode any
    /// colours (a restart and a user's Direct colours cannot be told apart).
    ///
    /// Known false keeps (accepted; the old lighting comes back at quit): the user picks the
    /// default mode (`modes[0]`) or the original mode; sets any colours in the live mode,
    /// including colours within the tolerance of an app frame or equal to an older session's
    /// frame or the original colours (audit 8, finding 4); changes anything before the app
    /// wrote a single frame; or picks another mode and also changes its colours. Audit 9.
    pub fn still_ours(&self, mode: &str, colors: &[Color], default: Option<&str>) -> bool {
        let t = &self.trace;
        if colors.len() != self.saved.colors.len() {
            return true; // reconfigured or restarted
        }
        let known_mode = mode == t.live_mode
            || mode == self.saved.mode
            || mode == t.default_mode
            || Some(mode) == default;
        if known_mode {
            return true;
        }
        // A blank buffer is what a restart leaves, never evidence (it would also count as
        // "close to" dark original colours).
        let our_buffer =
            !blank(colors) && (t.shows_a_frame(colors) || close(&self.saved.colors, colors));
        !our_buffer
    }
}

/// The original lighting of `target` after a take-over that read `taken` from the device:
/// an unrestored stash of the same target wins unless [`Stash::still_ours`] finds evidence that
/// the user changed the lighting meanwhile. A stash of another target is left alone (it is
/// restored separately). Returns the adopted stash's trace too: the device may still show
/// those frames.
pub(super) fn original(
    stash: &mut Option<Stash>,
    target: &Target,
    taken: Saved,
) -> (Saved, Option<Trace>) {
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
