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
//!
//! **Order of restores.** One device can be reached under two host names, and nothing tells
//! that apart from two machines with the same keyboard. What is saved under the second name is
//! then the app's own frame, not an original. The rules that give every device its original in
//! both cases, whatever fails or is retried:
//!
//! 1. Every saved lighting has an age: its [`StashId`], given when it was first taken and kept
//!    when a session adopts it or puts it back. Of one device, the oldest is the original.
//! 2. Two entries on different servers whose devices look alike are *related*: they may be one
//!    device ([`related`]). On the same server, different entries are different devices.
//! 3. Whoever writes to a device first marks the older related entries as disturbed
//!    ([`Stashes::disturb`]), and those are written again. So the oldest is always written last.
//!    Except when the device still shows exactly what the newer entry's own session left: a
//!    restored older one was put back after that session, so it is on another device.
//! 4. For that, a restored entry stays listed ([`Phase::Settled`]) while a newer related one is
//!    still to be restored. This includes the lighting a live session just put back.
//! 5. No entry is dropped because of what a device shows on a fresh connection, except that
//!    entry's own lighting. A restored entry stands for what its device shows now: a session
//!    that takes the device over reads it anew and keeps only the age.
//! 6. Reading and writing one device is never done by two restores at once (`Shared::turn` in
//!    `restore`), so no colours are written in an effect mode the other one just set.
//!
//! **Known limit.** Writing a restored entry again (rule 3) puts back what was saved, not what
//! the user has picked since. One device, a failed session under each of two names, the second
//! name dead: the original is put back over the first, the user picks another mode, and then the
//! second name answers again. The device ends on the old original, not on the later choice. (Two
//! machines can hit this only if the second one no longer shows the app's frame.) Reading the
//! first name's device again before each such write would tell, but needs one more connection,
//! to a server that may hang, inside the quit's budget and before every take-over; and after a
//! write that landed late it would read the app's frame. An original is worth more than that.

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

    fn may_be(&self, d: &DeviceIdent) -> bool {
        self.ident.looks_like(d)
    }
}

impl DeviceIdent {
    /// Same name, and no serials that say otherwise (an empty one says nothing).
    fn looks_like(&self, d: &Self) -> bool {
        let (a, b) = (&self.serial, &d.serial);
        d.name == self.name && (a == b || a.is_empty() || b.is_empty())
    }
}

/// Whether two entries may belong to one device reached under two host names. The location is
/// left out: an entry not looked up since a re-plug still has the old one.
fn related(a: (&Server, &DeviceIdent), b: (&Server, &DeviceIdent)) -> bool {
    !same_server(a.0, b.0) && a.1.looks_like(b.1)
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

    /// Whether the app wrote exactly this frame.
    fn has_frame(&self, colors: &[Color]) -> bool {
        self.seen.contains(&frame_hash(colors))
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

/// How far the restore of a stash is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    /// To be restored.
    Due,
    /// Restored; kept in case a newer related entry is written to the same device.
    Settled,
    /// Was restored, then its device was (or may have been) written to: to be restored again.
    Disturbed,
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
    pub phase: Phase,
}

impl Stash {
    pub fn new(server: Server, device: Known, saved: Saved, trace: Trace) -> Self {
        Self {
            server,
            device,
            saved,
            trace,
            phase: Phase::Due,
        }
    }

    /// Whether it belongs to this controller of this server.
    fn is_for(&self, server: &Server, device: &DeviceIdent) -> bool {
        self.device.ident == *device && same_server(&self.server, server)
    }

    fn at(&self) -> (&Server, &DeviceIdent) {
        (&self.server, &self.device.ident)
    }
}

/// Names one saved lighting, and orders them by age: a smaller one was taken earlier.
pub(super) type StashId = u64;

/// The pending stashes, one per controller, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Stashes {
    list: Vec<(StashId, Stash)>,
    next: StashId,
}

impl Stashes {
    /// The id for a lighting taken now: newer than all others.
    pub fn new_id(&mut self) -> StashId {
        self.next += 1;
        self.next
    }

    /// Adds the lighting taken as `id`, unless its controller has an older one already: that is
    /// the device's real original (a take-over after a failed restore reads the app's own
    /// colours), and is due again. Returns the id of the one that is pending now.
    pub fn put(&mut self, id: StashId, stash: Stash) -> StashId {
        let same = |s: &Stash| s.is_for(&stash.server, &stash.device.ident);
        if let Some((old, s)) = self.list.iter_mut().find(|(_, s)| same(s))
            && *old <= id
        {
            // Already back on the device: what was read since is the user's current lighting.
            if s.phase == Phase::Settled {
                *s = stash;
            }
            s.phase = Phase::Due;
            return *old;
        }
        self.list.retain(|(_, s)| !same(s));
        let at = self.list.partition_point(|(i, _)| *i < id);
        self.list.insert(at, (id, stash));
        id
    }

    pub fn get(&self, id: StashId) -> Option<&Stash> {
        self.list.iter().find(|(i, _)| *i == id).map(|(_, s)| s)
    }

    pub fn phase(&self, id: StashId) -> Option<Phase> {
        self.get(id).map(|s| s.phase)
    }

    /// The other entries that may be the same device as `of`, with their ids.
    fn related_to<'a>(
        &'a self,
        of: (&'a Server, &'a DeviceIdent),
    ) -> impl Iterator<Item = (StashId, &'a Stash)> {
        let related = move |s: &Stash| related(s.at(), of);
        self.list
            .iter()
            .filter(move |(_, s)| related(s))
            .map(|(i, s)| (*i, s))
    }

    /// Whether a restore still to come may be written over this device's lighting taken as `id`.
    pub fn awaits_newer(&self, id: StashId, server: &Server, device: &DeviceIdent) -> bool {
        self.related_to((server, device))
            .any(|(i, s)| i > id && s.phase != Phase::Settled)
    }

    /// The related entries of a listed one, older (`true`) or newer.
    pub fn relatives(&self, id: StashId, older: bool) -> Vec<StashId> {
        let Some(own) = self.get(id) else {
            return Vec::new();
        };
        let ids = self.related_to(own.at()).map(|(i, _)| i);
        ids.filter(|i| if older { *i < id } else { *i > id })
            .collect()
    }

    /// How many related entries of a listed one are to be restored.
    pub fn due_relatives(&self, id: StashId) -> usize {
        self.get(id).map_or(0, |own| {
            let related = self.related_to(own.at());
            related.filter(|(_, s)| s.phase != Phase::Settled).count()
        })
    }

    /// The device of the lighting taken as `id`, showing `now`, is about to be written to: older
    /// related entries that were restored have to be written again after it (rule 3).
    pub fn disturb(
        &mut self,
        id: StashId,
        server: &Server,
        device: &DeviceIdent,
        now: &DeviceState,
    ) {
        // A blank buffer is no evidence: a restarted server shows one too.
        let own = self.list.iter().find(|(_, s)| s.is_for(server, device));
        let as_left = own.is_some_and(|(_, s)| {
            now.active == s.trace.live_mode && !blank(&now.colors) && s.trace.has_frame(&now.colors)
        });
        for (i, s) in &mut self.list {
            // The frame may also be the older one's original, put back.
            let elsewhere = as_left
                && !(now.active == s.saved.mode
                    && close(&fit(&s.saved.colors, &now.colors), &now.colors));
            if *i < id
                && s.phase == Phase::Settled
                && !elsewhere
                && related(s.at(), (server, device))
            {
                s.phase = Phase::Disturbed;
            }
        }
    }

    /// A restore of `id` starts: what disturbs it from now on counts anew.
    pub fn begin(&mut self, id: StashId) {
        if let Some((_, s)) = self.list.iter_mut().find(|(i, _)| *i == id) {
            s.phase = Phase::Due;
        }
    }

    /// The lighting of `id` is back on its device.
    pub fn settle(&mut self, id: StashId) {
        if let Some((_, s)) = self.list.iter_mut().find(|(i, _)| *i == id) {
            s.phase = Phase::Settled;
        }
        self.forget_done();
    }

    /// Forgets every restored entry that no restore still to come can be written over (rule 4).
    pub fn forget_done(&mut self) {
        let done: Vec<StashId> = self
            .list
            .iter()
            .filter(|(i, s)| {
                s.phase == Phase::Settled && !self.awaits_newer(*i, &s.server, &s.device.ident)
            })
            .map(|(i, _)| *i)
            .collect();
        self.list.retain(|(i, _)| !done.contains(i));
    }

    /// Those to be restored (again).
    pub fn due(&self) -> Vec<StashId> {
        self.ids_where(|p| p != Phase::Settled)
    }

    /// Those restored before, but disturbed since.
    pub fn disturbed(&self) -> Vec<StashId> {
        self.ids_where(|p| p == Phase::Disturbed)
    }

    pub fn ids(&self) -> Vec<StashId> {
        self.ids_where(|_| true)
    }

    fn ids_where(&self, keep: impl Fn(Phase) -> bool) -> Vec<StashId> {
        let kept = self.list.iter().filter(|(_, s)| keep(s.phase));
        kept.map(|(id, _)| *id).collect()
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
        let mut placed: Vec<(usize, StashId)> = Vec::new();
        let mut merged: Vec<StashId> = Vec::new();
        self.list.retain_mut(|(id, s)| {
            if !same_server(&s.server, server) {
                return true;
            }
            let Some(index) = s.device.find(&devices) else {
                return true;
            };
            if let Some((_, older)) = placed.iter().find(|(i, _)| *i == index) {
                if s.phase != Phase::Settled {
                    merged.push(*older);
                }
                return false;
            }
            placed.push((index, *id));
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
        for (id, s) in &mut self.list {
            if merged.contains(id) && s.phase == Phase::Settled {
                s.phase = Phase::Disturbed;
            }
        }
    }

    /// The original lighting of a controller just taken over as `id`, which read `taken` from it:
    /// that controller's own pending stash wins (the take-over follows a failure, so whatever the
    /// device shows is no evidence of a user change), and its age is kept. Another controller's
    /// stash is never adopted; one under a host name that is not certainly this server's
    /// ([`same_server`]) is another controller's.
    ///
    /// A stash that is already back on the device ([`Phase::Settled`]) only gives its age: what
    /// was read is the user's current lighting.
    pub fn adopt(
        &mut self,
        id: StashId,
        server: &Server,
        device: &DeviceIdent,
        taken: Saved,
    ) -> Adopted {
        let own = self.list.iter().position(|(_, s)| s.is_for(server, device));
        let (id, saved, trace) = match own.map(|i| self.list.remove(i)) {
            Some((old, s)) if s.phase == Phase::Settled => (old, taken, None),
            Some((old, s)) => (old, s.saved, Some(s.trace)),
            None => (id, taken, None),
        };
        Adopted { id, saved, trace }
    }
}

/// What a take-over goes on with ([`Stashes::adopt`]).
#[derive(Debug, PartialEq)]
pub(super) struct Adopted {
    pub id: StashId,
    pub saved: Saved,
    /// The frames of the session before, which the device may still show.
    pub trace: Option<Trace>,
}
