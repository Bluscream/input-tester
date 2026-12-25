//! Tests of the lighting worker: pure rules, and the worker loop against a fake device that
//! can delay, hang or fail any operation (on tokio's paused clock, so timeouts are exact and
//! instant). A child module of `lighting`.

use std::sync::{Arc, Mutex, PoisonError};

use super::stash::{TRACE_FRAMES, fit, pick, user_switched_mode};
use super::*;

fn mode(name: &str, per_led: bool, auto_save: bool) -> ModeInfo {
    ModeInfo {
        name: name.to_owned(),
        per_led,
        auto_save,
        animated: false,
    }
}

fn effect(name: &str) -> ModeInfo {
    ModeInfo {
        animated: true,
        ..mode(name, true, false)
    }
}

fn saved(mode: &str) -> Saved {
    Saved {
        colors: vec![Color::new(1, 2, 3)],
        mode: mode.to_owned(),
    }
}

/// The app drove the device in "Direct" and last wrote a red frame.
fn trace() -> Trace {
    let mut t = Trace::new("Direct".to_owned(), "Direct".to_owned());
    t.wrote(&[Color::new(200, 0, 0)]);
    t
}

fn ident(name: &str, location: &str) -> DeviceIdent {
    DeviceIdent {
        name: name.to_owned(),
        location: location.to_owned(),
        serial: String::new(),
    }
}

fn stash_of(device: &str, mode: &str) -> Stash {
    Stash {
        server: ("127.0.0.1".to_owned(), 6742),
        device: ident(device, "HID: /dev/hidraw1"),
        saved: saved(mode),
        trace: trace(),
    }
}

/// What the device shows now: `active` with `colors`, its modes Direct, Rainbow, Static.
fn showing(active: &str, colors: &[Color]) -> DeviceState {
    DeviceState {
        modes: vec![
            mode("Direct", true, false),
            effect("Rainbow"),
            mode("Static", false, false),
        ],
        active: active.to_owned(),
        colors: colors.to_vec(),
    }
}

#[test]
fn only_a_mode_switch_on_the_live_connection_is_a_user_change() {
    let (saved, t) = (saved("Rainbow"), trace());
    let switched =
        |active: &str, colors: &[Color]| user_switched_mode(&saved, &t, &showing(active, colors));
    let red = [Color::new(200, 0, 0)];
    // Evidence: another mode while the buffer still shows the app's frame (or the original).
    assert!(switched("Static", &red), "the user picked Static");
    assert!(switched("Static", &[Color::new(1, 2, 3)]));
    // No evidence: a blank or foreign buffer, a known mode, a changed LED count.
    assert!(!switched("Static", &[Color::new(0, 0, 0)]));
    assert!(!switched("Static", &[Color::new(9, 60, 9)]));
    assert!(
        !switched("Direct", &[Color::new(7, 7, 7)]),
        "colours in the live mode: false keep"
    );
    assert!(!switched("Rainbow", &red), "the original mode");
    assert!(
        !switched("Static", &[Color::new(200, 0, 0); 2]),
        "another LED count"
    );
}

#[test]
fn quantised_colours_still_match_the_app_frame() {
    // A 4-bit channel truncated: 203 reads back as 192 (off by 11).
    let mut t = trace();
    t.wrote(&[Color::new(203, 0, 0)]);
    let now = showing("Static", &[Color::new(192, 0, 0)]);
    assert!(
        user_switched_mode(&saved("Rainbow"), &t, &now),
        "still the app's frame"
    );
}

#[test]
fn colours_are_fitted_to_the_leds_the_device_has_now() {
    let saved = [
        Color::new(1, 1, 1),
        Color::new(2, 2, 2),
        Color::new(3, 3, 3),
    ];
    let now4 = [Color::new(9, 9, 9); 4];
    assert_eq!(
        fit(&saved, &now4),
        [saved[0], saved[1], saved[2], Color::new(9, 9, 9)],
        "an extra LED keeps what it shows"
    );
    assert_eq!(fit(&saved, &now4[..2]), saved[..2], "cut to two LEDs");
}

#[test]
fn a_trace_keeps_the_last_frames() {
    let mut t = Trace::default();
    for c in 0..600u16 {
        let [lo, hi] = c.to_le_bytes();
        let frame = [Color::new(lo, hi, 0)];
        t.wrote(&frame);
        t.wrote(&frame); // a repeated frame is kept once
    }
    let frames: Vec<&Vec<Color>> = t.frames().collect();
    assert_eq!(frames.len(), TRACE_FRAMES);
    assert_eq!(
        *frames[0],
        [Color::new(88, 0, 0)],
        "frame 88 is the oldest kept"
    );
    assert_eq!(
        *frames[TRACE_FRAMES - 1],
        [Color::new(87, 2, 0)],
        "frame 599 the newest"
    );
}

#[test]
fn alternating_frames_do_not_push_older_ones_out() {
    let mut t = Trace::default();
    for c in 0..500u16 {
        let [lo, hi] = c.to_le_bytes();
        t.wrote(&[Color::new(lo, hi, 1)]);
    }
    let (a, b) = ([Color::new(255, 0, 0)], [Color::new(0, 255, 0)]);
    for _ in 0..1000 {
        t.wrote(&a);
        t.wrote(&b);
    }
    assert_eq!(t.frames().count(), 502);
    assert!(
        t.frames().any(|f| f[..] == [Color::new(0, 0, 1)]),
        "the first frame is kept"
    );
}

fn target(device: &str) -> Target {
    ("127.0.0.1".to_owned(), 6742, Some(device.to_owned()))
}

// ---- pure rules ---------------------------------------------------------------------------

#[test]
fn a_controller_adopts_only_its_own_stash() {
    let mut stashes = Stashes::default();
    stashes.put(stash_of("kbd", "Rainbow"));
    let other = stash_of("mouse", "Breathing");
    stashes.put(other.clone());
    // Another controller (a different first keyboard after a restart) adopts nothing.
    let stranger = (
        ("127.0.0.1".to_owned(), 6742),
        ident("Other Keyboard", "HID: /dev/hidraw7"),
    );
    assert_eq!(
        adopt(&mut stashes, &stranger, saved("Static")),
        (saved("Static"), None)
    );
    // The same controller adopts its own, with the frames the device still shows.
    let (got, inherited) = adopt(&mut stashes, &stash_of("kbd", "x").key(), saved("Direct"));
    assert_eq!(got, saved("Rainbow"));
    assert_eq!(inherited, Some(trace()));
    assert_eq!(
        stashes.keys(),
        [other.key()],
        "the other controller's stash stays pending"
    );
}

#[test]
fn an_older_stash_of_a_controller_is_never_overwritten() {
    let mut stashes = Stashes::default();
    stashes.put(stash_of("kbd", "Rainbow"));
    stashes.put(stash_of("kbd", "Direct")); // the app's own state, read after a failed restore
    let key = stash_of("kbd", "x").key();
    assert_eq!(
        stashes.get(&key).map(|s| s.saved.mode.as_str()),
        Some("Rainbow")
    );
}

#[test]
fn a_replugged_controller_is_found_by_name_and_serial() {
    let a = DeviceIdent {
        serial: "SN1".to_owned(),
        ..ident("Keyboard", "HID: /dev/hidraw1")
    };
    let moved = DeviceIdent {
        location: "HID: /dev/hidraw4".to_owned(),
        ..a.clone()
    };
    let other = ident("Mouse", "HID: /dev/hidraw2");
    assert_eq!(pick(&[other.clone(), a.clone()], &a), Some(1), "exact");
    assert_eq!(
        pick(&[other.clone(), moved.clone()], &a),
        Some(1),
        "re-plugged"
    );
    let twin = DeviceIdent {
        location: "HID: /dev/hidraw9".to_owned(),
        ..moved.clone()
    };
    assert_eq!(pick(&[moved, twin], &a), None, "two candidates: ambiguous");
    assert_eq!(pick(&[other], &a), None, "gone");
}

#[test]
fn per_led_effects_are_not_used() {
    // MSI boards: per-LED "Breathing" and "Flashing" with speed settings.
    let modes = [effect("Breathing"), effect("Flashing")];
    let message = live_mode("Board", &modes)
        .err()
        .map_or_default(|e| e.message);
    assert!(message.contains("only effects"), "{message}");
    let modes = [effect("Breathing"), effect("Static")];
    assert_eq!(
        live_mode("Board", &modes).ok(),
        Some(1),
        "a still name is trusted"
    );
}

#[test]
fn direct_wins_over_other_per_led_modes() {
    let modes = [
        mode("Static", true, false),
        mode("Direct", true, false),
        mode("Breathing", true, false),
    ];
    assert_eq!(live_mode("Mouse", &modes).ok(), Some(1));
}

#[test]
fn a_differently_named_per_led_mode_is_used() {
    let modes = [
        mode("Spectrum Cycle", false, false),
        mode("Custom", true, false),
    ];
    assert_eq!(live_mode("Keyboard", &modes).ok(), Some(1));
}

#[test]
fn modes_that_save_every_change_are_refused() {
    // The EVision 320F:505B in stock OpenRGB: per-LED only through a self-saving mode.
    let modes = [mode("Custom", true, true), mode("Static", false, true)];
    let message = live_mode("EVision Keyboard 320F:505B", &modes)
        .err()
        .map_or_default(|e| e.message);
    assert!(message.contains("no live per-LED mode"), "{message}");
    assert!(message.contains("\"Custom\""), "{message}");
}

#[test]
fn no_per_led_mode_at_all() {
    let modes = [mode("Rainbow", false, false)];
    let message = live_mode("Strip", &modes)
        .err()
        .map_or_default(|e| e.message);
    assert!(message.contains("no per-LED lighting mode"), "{message}");
}

// ---- the worker against a fake device -------------------------------------------------------

/// The fake device and the faults scripted into it.
struct World {
    state: DeviceState,
    /// The next N `set_mode` calls switch, then never answer (a lost acknowledgement).
    hang_set_mode: u32,
    /// The next N `set_mode` calls fail without switching.
    fail_set_mode: u32,
    /// The next N `set_leds` calls fail without writing.
    fail_set_leds: u32,
    /// Every `set_mode` takes this long.
    set_mode_delay: Duration,
    /// Every `set_leds` waits this long before writing.
    set_leds_delay: Duration,
    /// Every `connect` takes this long.
    connect_delay: Duration,
    /// `connect` accepts but never answers (a stuck server).
    connect_hangs: bool,
    /// The next N `connect` calls fail: "connection refused" if `refuse`, else another error.
    fail_connect: u32,
    refuse: bool,
    /// audit7: this many `set_leds` calls pass before `fail_set_leds` starts counting.
    pass_set_leds_first: u32,
    /// Colour channels are stored masked (`0xF8`: the device keeps 5 bits), as rounding
    /// devices do; `0xFF` stores them as written.
    round_mask: u8,
    /// Switching to "Direct" loads these stored colours into the buffer.
    direct_loads: Option<Color>,
    /// When each `connect` started.
    connects: Vec<tokio::time::Instant>,
    /// The next N `set_leds` calls never answer, before writing.
    hang_set_leds: u32,
    /// `set_leds` calls made while the active mode was not a per-LED one.
    effect_writes: u32,
    /// Which controller this is; `rank` orders the keyboards (lowest is "the first").
    ident: DeviceIdent,
    rank: u32,
}

const ORIGINAL: Color = Color::new(1, 2, 3);
const APP: Color = Color::new(200, 0, 0);

impl World {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            state: DeviceState {
                modes: vec![mode("Direct", true, false), effect("Rainbow")],
                active: "Rainbow".to_owned(),
                colors: vec![ORIGINAL; 3],
            },
            hang_set_mode: 0,
            fail_set_mode: 0,
            fail_set_leds: 0,
            set_mode_delay: Duration::ZERO,
            set_leds_delay: Duration::ZERO,
            connect_delay: Duration::ZERO,
            connect_hangs: false,
            fail_connect: 0,
            refuse: false,
            pass_set_leds_first: 0,
            round_mask: 0xFF,
            direct_loads: None,
            connects: Vec::new(),
            hang_set_leds: 0,
            effect_writes: 0,
            ident: DeviceIdent {
                name: "Fake Keyboard".to_owned(),
                location: "HID: /dev/hidraw1".to_owned(),
                serial: String::new(),
            },
            rank: 0,
        }))
    }
}

fn lock(world: &Mutex<World>) -> std::sync::MutexGuard<'_, World> {
    world.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A server with one or more fake keyboards.
struct Fake(Vec<Arc<Mutex<World>>>);
struct FakeLink(Arc<Mutex<World>>);

impl Link for FakeLink {
    fn name(&self) -> String {
        lock(&self.0).ident.name.clone()
    }

    fn ident(&self) -> DeviceIdent {
        lock(&self.0).ident.clone()
    }

    fn led_names(&self) -> Vec<String> {
        vec!["A".into(), "B".into(), "C".into()]
    }

    fn read_state(&mut self) -> impl Future<Output = Result<DeviceState>> + Send {
        std::future::ready(Ok(lock(&self.0).state.clone()))
    }

    async fn set_mode(&mut self, mode: &str, _max_brightness: bool) -> Result<()> {
        let (delay, hang) = {
            let mut w = lock(&self.0);
            if w.fail_set_mode > 0 {
                w.fail_set_mode -= 1;
                bail!("mode switch refused");
            }
            mode.clone_into(&mut w.state.active);
            if mode == "Direct"
                && let Some(loaded) = w.direct_loads
            {
                let n = w.state.colors.len();
                w.state.colors = vec![loaded; n];
            }
            let hang = w.hang_set_mode > 0;
            w.hang_set_mode = w.hang_set_mode.saturating_sub(1);
            (w.set_mode_delay, hang)
        };
        tokio::time::sleep(delay).await;
        if hang {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    async fn set_leds(&mut self, colors: Vec<Color>) -> Result<()> {
        let (delay, hang) = {
            let mut w = lock(&self.0);
            let hang = w.hang_set_leds > 0;
            w.hang_set_leds = w.hang_set_leds.saturating_sub(1);
            (w.set_leds_delay, hang)
        };
        tokio::time::sleep(delay).await;
        if hang {
            std::future::pending::<()>().await;
        }
        let mut w = lock(&self.0);
        let active = w.state.active.clone();
        if !w.state.modes.iter().any(|m| m.name == active && m.per_led) {
            w.effect_writes += 1;
        }
        let mask = w.round_mask;
        let colors: Vec<Color> = colors
            .into_iter()
            .map(|c| Color::new(c.r & mask, c.g & mask, c.b & mask))
            .collect();
        if w.pass_set_leds_first > 0 {
            w.pass_set_leds_first -= 1;
            w.state.colors = colors;
            return Ok(());
        }
        if w.fail_set_leds > 0 {
            w.fail_set_leds -= 1;
            bail!("stream out of sync");
        }
        w.state.colors = colors;
        Ok(())
    }
}

impl Connector for Fake {
    type Link = FakeLink;

    async fn connect(
        &self,
        _target: &Target,
        exact: Option<&DeviceIdent>,
    ) -> Result<(FakeLink, Names)> {
        // The exact controller if asked for, else the first keyboard (lowest rank).
        let picked = match exact {
            Some(id) => {
                let idents: Vec<DeviceIdent> =
                    self.0.iter().map(|w| lock(w).ident.clone()).collect();
                pick(&idents, id).and_then(|i| self.0.get(i))
            }
            None => self.0.iter().min_by_key(|w| lock(w).rank),
        };
        let world = Arc::clone(picked.ok_or_else(|| anyhow!("no such device"))?);
        let (delay, hangs, fail, refuse) = {
            let mut w = lock(&world);
            w.connects.push(tokio::time::Instant::now());
            let fail = w.fail_connect > 0;
            w.fail_connect = w.fail_connect.saturating_sub(1);
            (w.connect_delay, w.connect_hangs, fail, w.refuse)
        };
        tokio::time::sleep(delay).await;
        if hangs {
            std::future::pending::<()>().await;
        }
        if fail && refuse {
            return Err(Unreachable("connection refused".to_owned()).into());
        }
        if fail {
            bail!("handshake failed");
        }
        Ok((FakeLink(world), Vec::new()))
    }
}

/// Starts the worker on `world`; returns its command channel.
fn start(world: &Arc<Mutex<World>>) -> mpsc::UnboundedSender<Command> {
    start_watched(world).0
}

/// Statuses the worker reported, in order.
type Statuses = Arc<Mutex<Vec<DeviceStatus>>>;

/// Starts the worker on `world`, recording the statuses it reports.
fn start_watched(world: &Arc<Mutex<World>>) -> (mpsc::UnboundedSender<Command>, Statuses) {
    let (tx, rx) = mpsc::unbounded_channel();
    let statuses: Statuses = Arc::default();
    let seen = Arc::clone(&statuses);
    tokio::spawn(run(Fake(vec![Arc::clone(world)]), rx, move |r: Report| {
        if let Report::Status(s) = r {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(s);
        }
    }));
    (tx, statuses)
}

fn last_status(statuses: &Statuses) -> Option<DeviceStatus> {
    statuses
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last()
        .cloned()
}

fn connect_cmd() -> Command {
    let (host, port, device) = target("kbd");
    Command::Connect { host, port, device }
}

/// Sends `End` (restore) and waits for its reply; returns how long that took.
async fn quit(tx: &mpsc::UnboundedSender<Command>) -> Duration {
    let (done, replied) = std::sync::mpsc::channel();
    let sent = tokio::time::Instant::now();
    assert!(
        tx.send(Command::End {
            restore: true,
            done: Some(done),
        })
        .is_ok()
    );
    while replied.try_recv().is_err() {
        assert!(
            sent.elapsed() < Duration::from_secs(60),
            "End never replied"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    sent.elapsed()
}

fn shows(world: &Mutex<World>) -> (String, Vec<Color>) {
    let w = lock(world);
    (w.state.active.clone(), w.state.colors.clone())
}

#[tokio::test(start_paused = true)]
async fn a_take_over_that_times_out_is_still_restored() {
    let world = World::new();
    // The switch to Direct happens, but its acknowledgement never comes.
    lock(&world).hang_set_mode = 1;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(CONNECT_TIMEOUT + Duration::from_millis(100)).await;
    assert_eq!(shows(&world).0, "Direct", "the device was switched");
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn a_stash_of_the_same_device_is_never_overwritten() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(shows(&world), ("Direct".to_owned(), vec![APP; 3]));
    // The next frame fails: the original (Rainbow) is stashed, a reconnect follows in 1 s.
    // That reconnect's take-over reads the app's own state, then fails to switch: its saved
    // state (Direct, app colours) must not replace the stash.
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_set_mode = 1;
    }
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(0, 0, 200); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn quit_during_a_slow_take_over_restores_at_once() {
    let world = World::new();
    lock(&world).hang_set_mode = 1;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    // Mid take-over (its timeout is 3 s away), the app quits.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let took = quit(&tx).await;
    assert!(
        took < Duration::from_millis(200),
        "End cancelled the Connect: {took:?}"
    );
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn quit_replies_only_after_the_restore() {
    let world = World::new();
    lock(&world).set_mode_delay = Duration::from_secs(1);
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let took = quit(&tx).await;
    // The reply waited for the slow mode switch of the restore, and stayed within budget.
    assert!(took >= Duration::from_secs(1), "{took:?}");
    assert!(took < END_BUDGET, "{took:?}");
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

// ---- more worker cases --------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_stuck_server_is_not_responding() {
    let world = World::new();
    lock(&world).connect_hangs = true;
    let (tx, statuses) = start_watched(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(CONNECT_TIMEOUT + Duration::from_millis(100)).await;
    assert!(
        matches!(
            last_status(&statuses),
            Some(DeviceStatus::NotResponding { .. })
        ),
        "{:?}",
        last_status(&statuses)
    );
    let took = quit(&tx).await;
    assert!(took < Duration::from_millis(100), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_is_unreachable() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.fail_connect = 1;
        w.refuse = true;
    }
    let (tx, statuses) = start_watched(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        matches!(
            last_status(&statuses),
            Some(DeviceStatus::Error {
                unreachable: true,
                ..
            })
        ),
        "{:?}",
        last_status(&statuses)
    );
    // Another kind of failure is an error, but not "unreachable" (no install offer).
    lock(&world).fail_connect = 1;
    lock(&world).refuse = false;
    tokio::time::sleep(Duration::from_millis(1000)).await; // the reconnect fires
    assert!(
        matches!(
            last_status(&statuses),
            Some(DeviceStatus::Error {
                unreachable: false,
                ..
            })
        ),
        "{:?}",
        last_status(&statuses)
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_reconnect_keeps_the_stash_for_later() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The live restore fails, and so does the fresh connection to restore over.
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(shows(&world).0, "Direct", "nothing restored yet");
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn quit_while_the_fresh_restore_is_writing_keeps_the_stash() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The live restore fails; over the new connection, writing the colours back is slow and
    // has not happened yet when the app quits.
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.set_leds_delay = Duration::from_millis(400);
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    tokio::time::sleep(Duration::from_millis(600)).await; // live try done, fresh write pending
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![APP; 3]),
        "nothing restored yet"
    );
    lock(&world).set_leds_delay = Duration::ZERO;
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn disconnect_restores_and_reports_disabled() {
    let world = World::new();
    let (tx, statuses) = start_watched(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    assert!(tx.send(Command::Disconnect).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
    assert_eq!(last_status(&statuses), Some(DeviceStatus::Disabled));
}

#[tokio::test(start_paused = true)]
async fn commands_behind_an_in_flight_connect_run_after_it() {
    let world = World::new();
    lock(&world).set_mode_delay = Duration::from_millis(500);
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Queued while the take-over is still switching modes.
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        shows(&world).1,
        vec![ORIGINAL; 3],
        "not yet: the Connect runs"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![APP; 3]),
        "then the frame"
    );
}

#[path = "lighting_tests_audit.rs"]
mod audit;
#[path = "lighting_tests_audit10.rs"]
mod audit10;
#[path = "lighting_tests_audit8.rs"]
mod audit8;
#[path = "lighting_tests_audit9.rs"]
mod audit9;
