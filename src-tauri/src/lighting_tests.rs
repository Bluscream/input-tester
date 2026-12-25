//! Tests of the lighting worker: pure rules, and the worker loop against a fake device that
//! can delay, hang or fail any operation (on tokio's paused clock, so timeouts are exact and
//! instant). A child module of `lighting`.

use std::sync::{Arc, Mutex, PoisonError};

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
    Trace {
        live_mode: "Direct".to_owned(),
        default_mode: "Direct".to_owned(),
        wrote: vec![vec![Color::new(200, 0, 0)]],
    }
}

#[test]
fn a_stash_is_dropped_when_the_user_changed_the_device() {
    let stash = Stash {
        target: target("kbd"),
        saved: saved("Rainbow"),
        trace: trace(),
    };
    let red = [Color::new(200, 0, 0)];
    assert!(
        stash.still_ours("Direct", &red, None),
        "the app's last frame"
    );
    assert!(
        stash.still_ours("Direct", &[Color::new(1, 2, 3)], None),
        "the original colours"
    );
    assert!(
        !stash.still_ours("Direct", &[Color::new(7, 7, 7)], None),
        "colours the user set"
    );
    assert!(
        !stash.still_ours("Static", &red, None),
        "a mode the user picked"
    );
    // On a reconnect, the device's current state wins over a stale stash.
    let mut stale = Some(stash);
    let now = Saved {
        colors: vec![Color::new(7, 7, 7)],
        mode: "Direct".to_owned(),
    };
    assert_eq!(
        original(&mut stale, &target("kbd"), now.clone()),
        (now, None)
    );
    assert_eq!(stale, None, "the stale stash is gone");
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
    assert_eq!(t.wrote.len(), TRACE_FRAMES);
    assert_eq!(
        t.wrote[0],
        [Color::new(88, 0, 0)],
        "frame 88 is the oldest kept"
    );
    assert_eq!(
        t.wrote[TRACE_FRAMES - 1],
        [Color::new(87, 2, 0)],
        "frame 599 the newest"
    );
}

fn target(device: &str) -> Target {
    ("127.0.0.1".to_owned(), 6742, Some(device.to_owned()))
}

// ---- pure rules ---------------------------------------------------------------------------

#[test]
fn an_unrestored_stash_of_the_same_device_is_the_original() {
    let mut stash = Some(Stash {
        target: target("kbd"),
        saved: saved("Rainbow"),
        trace: trace(),
    });
    // After a failed restore the device shows the app's own Direct colours.
    let (got, inherited) = original(&mut stash, &target("kbd"), saved("Direct"));
    assert_eq!(got, saved("Rainbow"));
    assert_eq!(
        inherited,
        Some(trace()),
        "with the frames the device still shows"
    );
    assert_eq!(stash, None, "used up");
}

#[test]
fn a_stash_of_another_device_is_never_overwritten() {
    let other = Some(Stash {
        target: target("mouse"),
        saved: saved("Breathing"),
        trace: trace(),
    });
    let mut stash = other.clone();
    let (got, _) = original(&mut stash, &target("kbd"), saved("Static"));
    assert_eq!(got, saved("Static"), "the new device's own state");
    assert_eq!(stash, other, "kept for its own restore");
    assert_eq!(
        original(&mut None, &target("kbd"), saved("Static")),
        (saved("Static"), None)
    );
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
        }))
    }
}

fn lock(world: &Mutex<World>) -> std::sync::MutexGuard<'_, World> {
    world.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Fake(Arc<Mutex<World>>);
struct FakeLink(Arc<Mutex<World>>);

impl Link for FakeLink {
    fn name(&self) -> String {
        "Fake Keyboard".to_owned()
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
        let delay = lock(&self.0).set_leds_delay;
        tokio::time::sleep(delay).await;
        let mut w = lock(&self.0);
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

    async fn connect(&self, _target: &Target) -> Result<(FakeLink, Names)> {
        let (delay, hangs, fail, refuse) = {
            let mut w = lock(&self.0);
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
        Ok((FakeLink(Arc::clone(&self.0)), Vec::new()))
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
    tokio::spawn(run(Fake(Arc::clone(world)), rx, move |r: Report| {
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
#[path = "lighting_tests_audit8.rs"]
mod audit8;
