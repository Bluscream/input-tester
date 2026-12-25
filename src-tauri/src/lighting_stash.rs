//! The saved lighting of each device and when it may be put back. A child module of `lighting`.
//!
//! **Design principle.** A false drop loses the user's own lighting for good; a false keep
//! only puts their old lighting back at quit, which they can redo. So a stash is kept unless
//! there is positive evidence that the user changed the lighting, and false keeps are
//! documented rather than chased (see [`user_switched_mode`]).
//!
//! Every stash belongs to one controller (server plus [`DeviceIdent`]); several can be pending
//! at once (the user switched devices or servers while `OpenRGB` was down). Each is restored on
//! its own controller only, never adopted by or written to another.

use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

use openrgb2::Color;

use super::DeviceState;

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

/// Host and port of an `OpenRGB` server.
pub(super) type Server = (String, u16);

/// Which of `devices` is `want`: the exact controller, else (it was re-plugged and its
/// location changed) the only one with its name and serial, else the only one with its name.
/// `None` when there is no such controller, or the fallback would be ambiguous.
pub(super) fn pick(devices: &[DeviceIdent], want: &DeviceIdent) -> Option<usize> {
    let unique = |same: &dyn Fn(&DeviceIdent) -> bool| {
        let mut hits = devices.iter().enumerate().filter(|(_, d)| same(d));
        match (hits.next(), hits.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        }
    };
    devices
        .iter()
        .position(|d| d == want)
        .or_else(|| unique(&|d| d.name == want.name && d.serial == want.serial))
        .or_else(|| unique(&|d| d.name == want.name))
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
    /// Hashes of `frames`, for the "already known" check without a second copy of each frame.
    seen: HashSet<u64>,
}

/// How many distinct frames a [`Trace`] keeps (oldest out first). A session can write
/// thousands (fades); 512 frames of a 128-LED keyboard are about 200 KB (3 bytes per LED).
pub(super) const TRACE_FRAMES: usize = 512;

/// How far a colour channel the device reports may be from the one the app wrote and still
/// count as the app's. Devices quantise: a 4-bit channel truncated loses up to 15 (203 reads
/// back as 192), rounded up to 8; ±16 covers both for any depth of 4 bits or more.
pub(super) const COLOUR_TOLERANCE: u8 = 16;

fn frame_hash(colors: &[Color]) -> u64 {
    let mut h = DefaultHasher::new();
    colors.hash(&mut h);
    h.finish()
}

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
        if !self.seen.insert(frame_hash(colors)) {
            return;
        }
        if self.frames.len() == TRACE_FRAMES
            && let Some(oldest) = self.frames.pop_front()
        {
            self.seen.remove(&frame_hash(&oldest));
        }
        self.frames.push_back(colors.to_vec());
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

/// `colors` fitted to a device that now has `current.len()` LEDs: cut off, or the extra LEDs
/// keep what they show. After a restart that changed the LED count, the mode and whatever LEDs
/// still map are restored.
pub(super) fn fit(colors: &[Color], current: &[Color]) -> Vec<Color> {
    current
        .iter()
        .enumerate()
        .map(|(i, now)| colors.get(i).copied().unwrap_or(*now))
        .collect()
}

/// Whether a device the app is still connected to (the same live connection it wrote its
/// frames over) was switched by the user to another mode: a mode that is none of the live
/// mode, the original mode or the default mode, while the colour buffer still shows the app's
/// frames (or the original colours). Then the user's choice wins, and the quit leaves it.
///
/// This is the only evidence of a user change. Anything seen on a fresh connection (after a
/// lost connection, a failed write or a backoff, when `OpenRGB` may have restarted into its
/// default or a stored mode, with any buffer and LED count) is not evidence: the stash is kept.
///
/// Known false keeps (accepted; the old lighting comes back at quit, which the user can redo):
/// any change made while the connection was lost (another mode, other colours); the default
/// (`modes[0]`) or the original mode picked on the live connection; colours set in the live
/// mode, including ones within the tolerance of an app frame or equal to an older frame or the
/// original colours; anything changed before the app wrote a frame; another mode picked
/// together with new colours.
pub(super) fn user_switched_mode(saved: &Saved, trace: &Trace, now: &DeviceState) -> bool {
    let (mode, colors) = (now.active.as_str(), now.colors.as_slice());
    let known_mode = mode == trace.live_mode
        || mode == saved.mode
        || mode == trace.default_mode
        || now.modes.first().is_some_and(|m| m.name == mode);
    if known_mode || colors.len() != saved.colors.len() || blank(colors) {
        return false;
    }
    trace.shows_a_frame(colors) || close(&saved.colors, colors)
}

/// A device's own lighting that is not restored yet, kept while there is no connection to
/// restore it through (after an error, during the reconnect backoff).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Stash {
    pub server: Server,
    /// The controller it belongs to: restores go there, never to a re-resolved "first keyboard".
    pub device: DeviceIdent,
    pub saved: Saved,
    pub trace: Trace,
}

/// Which controller a stash belongs to.
pub(super) type StashKey = (Server, DeviceIdent);

impl Stash {
    pub fn key(&self) -> StashKey {
        (self.server.clone(), self.device.clone())
    }
}

/// The pending stashes, one per controller.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Stashes(Vec<Stash>);

impl Stashes {
    /// Adds a stash unless its controller has one already: that older one is the device's real
    /// original (a take-over after a failed restore reads the app's own colours).
    pub fn put(&mut self, stash: Stash) {
        if self.0.iter().all(|s| s.key() != stash.key()) {
            self.0.push(stash);
        }
    }

    pub fn get(&self, key: &StashKey) -> Option<&Stash> {
        self.0.iter().find(|s| &s.key() == key)
    }

    pub fn remove(&mut self, key: &StashKey) -> Option<Stash> {
        let i = self.0.iter().position(|s| &s.key() == key)?;
        Some(self.0.remove(i))
    }

    pub fn keys(&self) -> Vec<StashKey> {
        self.0.iter().map(Stash::key).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The original lighting of a controller just taken over, which read `taken` from it: that
/// controller's own pending stash wins (the take-over follows a failure, so whatever the device
/// shows is no evidence of a user change). Another controller's stash is never adopted. Returns
/// the adopted stash's trace too: the device may still show those frames.
pub(super) fn adopt(stashes: &mut Stashes, key: &StashKey, taken: Saved) -> (Saved, Option<Trace>) {
    match stashes.remove(key) {
        Some(s) => (s.saved, Some(s.trace)),
        None => (taken, None),
    }
}
