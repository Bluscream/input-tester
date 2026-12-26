//! The saved lighting of each device and when it may be put back. A child module of `lighting`.
//!
//! **Design principle.** A false drop loses the user's own lighting for good; a false keep
//! only puts their old lighting back at quit, which they can redo. So a stash is kept unless
//! there is positive evidence that the user changed the lighting, and false keeps are
//! documented rather than chased (see [`user_switched_mode`]).
//!
//! Every stash belongs to one controller (server plus [`DeviceIdent`]); several can be pending
//! at once (the user switched devices or servers while `OpenRGB` was down). Each is restored on
//! its own controller only, never adopted by or written to another; when it cannot be told
//! which of two twins is the right one, it stays pending ([`Known::find`]).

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

/// Whether two addresses are certainly the same server: equal, or both this machine
/// (`localhost`, `127.0.0.1`, `::1`) on the same port. Other spellings (a host name and its
/// address) are not resolved, so they count as different.
pub(super) fn same_server(a: &Server, b: &Server) -> bool {
    use crate::hidraw::is_local_host;
    a.1 == b.1 && (a.0.eq_ignore_ascii_case(&b.0) || (is_local_host(&a.0) && is_local_host(&b.0)))
}

/// A controller, and what else its server listed when it was last seen there: that tells a
/// re-plugged controller (its location is new) from an identical twin (which was there too).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Known {
    pub ident: DeviceIdent,
    pub others: Vec<DeviceIdent>,
}

impl Known {
    /// Entry `index` of a server's device list.
    pub fn at(devices: &[DeviceIdent], index: usize) -> Option<Self> {
        let ident = devices.get(index)?.clone();
        let others = devices.iter().enumerate();
        let others = others.filter(|(i, _)| *i != index);
        Some(Self {
            ident,
            others: others.map(|(_, d)| d.clone()).collect(),
        })
    }

    /// Which of `devices` this controller is now: the exact one, else (it was re-plugged and
    /// its location changed) the only newcomer that can be it. `None` if it is gone, or if
    /// that cannot be told.
    ///
    /// A newcomer was not listed next to it before, has its name, and no other serial (an
    /// empty serial says nothing). When a twin from back then is gone from its place as well,
    /// the newcomer may just as well be that twin: ambiguous, unless its serial decides.
    ///
    /// Known limit: a twin that was first plugged in after the last look at the device list,
    /// or that got the very location this controller had, is taken for it. The device list
    /// has nothing to tell them apart by.
    pub fn find(&self, devices: &[DeviceIdent]) -> Option<usize> {
        let exact = devices.iter().position(|d| *d == self.ident);
        exact.or_else(|| {
            let same_serial =
                |d: &DeviceIdent| !d.serial.is_empty() && d.serial == self.ident.serial;
            self.newcomer(devices, &|d| same_serial(d))
                .or_else(|| self.newcomer(devices, &|_| true))
        })
    }

    /// The only device that is new since the last look, may be this one and satisfies `also`.
    fn newcomer(
        &self,
        devices: &[DeviceIdent],
        also: &dyn Fn(&DeviceIdent) -> bool,
    ) -> Option<usize> {
        let may_be = |d: &DeviceIdent| self.may_be(d) && also(d);
        if self
            .others
            .iter()
            .any(|d| may_be(d) && !devices.contains(d))
        {
            return None;
        }
        let mut hits = devices.iter().enumerate();
        let mut next = || {
            hits.by_ref()
                .find(|(_, d)| may_be(d) && !self.others.contains(d))
        };
        match (next(), next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        }
    }

    /// Same name, and no serials that say otherwise.
    fn may_be(&self, d: &DeviceIdent) -> bool {
        let (a, b) = (&self.ident.serial, &d.serial);
        d.name == self.ident.name && (a == b || a.is_empty() || b.is_empty())
    }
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

    pub fn shows_a_frame(&self, colors: &[Color]) -> bool {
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

/// Whether a device in this state already shows its own lighting, so a restore is not needed
/// (an earlier attempt's slow write landed after that attempt timed out).
///
/// A buffer merely within the tolerance of the original is not enough where the app may have
/// put it there: in the live mode, or when it is also one of the app's frames (the original is
/// dim and the app wrote black). Restoring once more is harmless, dropping the stash is not.
/// A device that lists no LEDs yet (still starting) shows nothing of its colours either.
pub(super) fn already_restored(saved: &Saved, trace: &Trace, now: &DeviceState) -> bool {
    let want = fit(&saved.colors, &now.colors);
    now.active == saved.mode
        && (saved.colors.is_empty() || !now.colors.is_empty())
        && (want == now.colors
            || (now.active != trace.live_mode
                && close(&want, &now.colors)
                && !trace.shows_a_frame(&now.colors)))
}

/// A device's own lighting that is not restored yet, kept while there is no connection to
/// restore it through (after an error, during the reconnect backoff).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Stash {
    pub server: Server,
    /// The controller it belongs to: restores go there, never to a re-resolved "first keyboard".
    pub device: Known,
    pub saved: Saved,
    pub trace: Trace,
    /// Older stashes restored meanwhile that may be this same controller, reached under another
    /// host name (see [`Stashes::restored`]).
    pub aliases: Vec<Saved>,
}

impl Stash {
    pub fn new(server: Server, device: Known, saved: Saved, trace: Trace) -> Self {
        Self {
            server,
            device,
            saved,
            trace,
            aliases: Vec::new(),
        }
    }

    /// Whether a device in this state is the one an older stash was just restored on: this
    /// stash was then taken from a device the app was driving, and is no original.
    ///
    /// That state is evidence only if the app cannot have put it there itself.
    pub fn is_settled(&self, now: &DeviceState) -> bool {
        let apps_own = now.active == self.trace.live_mode && self.trace.shows_a_frame(&now.colors);
        !apps_own
            && self
                .aliases
                .iter()
                .any(|a| already_restored(a, &self.trace, now))
    }

    /// Whether it belongs to this controller of this server.
    fn is_for(&self, server: &Server, device: &DeviceIdent) -> bool {
        self.device.ident == *device && same_server(&self.server, server)
    }
}

/// Names one pending stash for as long as it is pending (its device's location may change).
pub(super) type StashId = u64;

/// The pending stashes, one per controller, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Stashes {
    list: Vec<(StashId, Stash)>,
    next: StashId,
}

impl Stashes {
    /// Adds a stash unless its controller has one already: that older one is the device's real
    /// original (a take-over after a failed restore reads the app's own colours). Returns the
    /// id of the one that is pending now.
    pub fn put(&mut self, stash: Stash) -> StashId {
        let same = |s: &Stash| s.is_for(&stash.server, &stash.device.ident);
        if let Some((id, _)) = self.list.iter().find(|(_, s)| same(s)) {
            return *id;
        }
        let id = self.next;
        self.next += 1;
        self.list.push((id, stash));
        id
    }

    pub fn get(&self, id: StashId) -> Option<&Stash> {
        self.list.iter().find(|(i, _)| *i == id).map(|(_, s)| s)
    }

    /// Takes out a stash whose lighting is back on its device.
    ///
    /// The same device may have a newer stash under another host name (`127.0.0.1` and the
    /// machine's name): nothing tells for sure, so both were kept. Those newer ones remember
    /// what was restored, and are dropped if their device turns out to show exactly that.
    pub fn restored(&mut self, id: StashId) {
        let Some(i) = self.list.iter().position(|(i, _)| *i == id) else {
            return;
        };
        let (_, done) = self.list.remove(i);
        for (_, newer) in &mut self.list[i..] {
            if newer.device.ident == done.device.ident {
                newer.aliases.push(done.saved.clone());
            }
        }
    }

    pub fn ids(&self) -> Vec<StashId> {
        self.list.iter().map(|(id, _)| *id).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Learns from a fresh device list of `server` (any entry of it, as `seen`): stashes of
    /// controllers that were re-plugged follow them to their new location. Should two stashes
    /// turn out to belong to one controller, the older one is its real original.
    pub fn follow(&mut self, server: &Server, seen: &Known) {
        let devices: Vec<DeviceIdent> = std::iter::once(&seen.ident)
            .chain(&seen.others)
            .cloned()
            .collect();
        let mut placed: Vec<usize> = Vec::new();
        self.list.retain_mut(|(_, s)| {
            if !same_server(&s.server, server) {
                return true;
            }
            let Some(index) = s.device.find(&devices) else {
                return true;
            };
            if placed.contains(&index) {
                return false;
            }
            placed.push(index);
            if let Some(now) = Known::at(&devices, index) {
                if now.ident != s.device.ident {
                    tracing::info!(
                        device = %now.ident.name,
                        from = %s.device.ident.location,
                        to = %now.ident.location,
                        "a device with pending lighting was re-plugged"
                    );
                }
                s.device = now;
            }
            true
        });
    }

    /// The original lighting of a controller just taken over, which read `taken` from it: that
    /// controller's own pending stash wins (the take-over follows a failure, so whatever the
    /// device shows is no evidence of a user change). Another controller's stash is never
    /// adopted. Returns the adopted stash's trace too: the device may still show those frames.
    ///
    /// The same controller under a host name that is not certainly this server's
    /// ([`same_server`]) is another controller: a second machine can have the same keyboard on
    /// the same node, and what it shows proves nothing (dark LEDs look like the app's frames).
    /// Then `taken` is kept as that device's own, and both get restored.
    pub fn adopt(
        &mut self,
        server: &Server,
        device: &DeviceIdent,
        taken: Saved,
    ) -> (Saved, Option<Trace>) {
        match self.list.iter().position(|(_, s)| s.is_for(server, device)) {
            Some(i) => {
                let (_, s) = self.list.remove(i);
                (s.saved, Some(s.trace))
            }
            None => (taken, None),
        }
    }
}
