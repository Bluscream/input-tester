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
    assert!(stash.still_ours("Direct", &red), "the app's last frame");
    assert!(
        stash.still_ours("Direct", &[Color::new(1, 2, 3)]),
        "the original colours"
    );
    assert!(
        !stash.still_ours("Direct", &[Color::new(7, 7, 7)]),
        "colours the user set"
    );
    assert!(!stash.still_ours("Static", &red), "a mode the user picked");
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
    for c in 0..5u8 {
        t.wrote(&[Color::new(c, 0, 0)]);
    }
    let firsts: Vec<u8> = t.wrote.iter().map(|w| w[0].r).collect();
    assert_eq!(firsts, [2, 3, 4]);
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

// ---- audit round 6: the auditor's probes, adopted -----------------------------------------

#[tokio::test(start_paused = true)]
async fn audit_quit_during_restore_over_new_connection_keeps_stash() {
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
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1; // the restore over the live connection fails once
        w.connect_delay = Duration::from_secs(1); // the fresh connection is slow
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    tokio::time::sleep(Duration::from_millis(500)).await;
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![ORIGINAL; 3]));
}

#[tokio::test(start_paused = true)]
async fn audit_connect_queued_before_quit_does_not_retake_after_restore() {
    let world = World::new();
    lock(&world).set_mode_delay = Duration::from_secs(1);
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tx.send(connect_cmd()).is_ok()); // a Reload while the first Connect is in flight
    tokio::time::sleep(Duration::from_millis(100)).await;
    quit(&tx).await;
    let original = ("Rainbow".to_owned(), vec![ORIGINAL; 3]);
    assert_eq!(shows(&world), original, "right after quit");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(shows(&world), original, "5 s after quit");
}

#[tokio::test(start_paused = true)]
async fn audit_backoff_stash_then_disconnect_then_quit() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.connect_delay = Duration::from_secs(1);
    }
    // Fails: the original is stashed and a reconnect is scheduled.
    assert!(
        tx.send(Command::Apply(vec![Rgb::new(200, 0, 0); 3]))
            .is_ok()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tx.send(Command::Disconnect).is_ok()); // restore_stash connecting (1 s)
    tokio::time::sleep(Duration::from_millis(300)).await;
    quit(&tx).await;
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

// ======================= audit round 7 probes (scratch copy only) =======================

fn original_state() -> (String, Vec<Color>) {
    ("Rainbow".to_owned(), vec![ORIGINAL; 3])
}

fn apply(tx: &mpsc::UnboundedSender<Command>, c: u8) {
    assert!(tx.send(Command::Apply(vec![Rgb::new(c, 0, 0); 3])).is_ok());
}

async fn ms(n: u64) {
    tokio::time::sleep(Duration::from_millis(n)).await;
}

/// Quit, then check the device right away and 6 s later (nothing may re-take it).
async fn quit_and_check(
    world: &Arc<Mutex<World>>,
    tx: &mpsc::UnboundedSender<Command>,
) -> Option<String> {
    let took = quit(tx).await;
    let now = shows(world);
    // Anything sent after End must be ignored.
    let _ = tx.send(connect_cmd());
    apply(tx, 9);
    ms(6000).await;
    let later = shows(world);
    if took > END_BUDGET + Duration::from_millis(50) {
        return Some(format!("End took {took:?}"));
    }
    if now != original_state() {
        return Some(format!("right after quit: {now:?}"));
    }
    if later != original_state() {
        return Some(format!("6 s after quit: {later:?}"));
    }
    None
}

fn slow(world: &Arc<Mutex<World>>, d: u64) {
    let mut w = lock(world);
    w.connect_delay = Duration::from_millis(d);
    w.set_mode_delay = Duration::from_millis(d);
    w.set_leds_delay = Duration::from_millis(d);
}

fn report_sweep(name: &str, bad: &[(u64, String)]) {
    for (t, why) in bad {
        println!("SWEEP {name} t={t}ms: {why}");
    }
    assert!(bad.is_empty(), "{name}: {} offsets failed", bad.len());
}

#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_during_first_connect() {
    let mut bad = Vec::new();
    for t in (0..=2000).step_by(25) {
        let world = World::new();
        slow(&world, 300);
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(t).await;
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("first-connect", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_during_reload() {
    let mut bad = Vec::new();
    for t in (0..=2500).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        slow(&world, 300);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(t).await;
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("reload", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_during_disconnect_with_failing_live_restore() {
    let mut bad = Vec::new();
    for t in (0..=3000).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        slow(&world, 300);
        lock(&world).fail_set_leds = 1;
        assert!(tx.send(Command::Disconnect).is_ok());
        ms(t).await;
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("disconnect-failing-live", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_during_plain_disconnect() {
    let mut bad = Vec::new();
    for t in (0..=2000).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        slow(&world, 300);
        assert!(tx.send(Command::Disconnect).is_ok());
        ms(t).await;
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("disconnect", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_across_backoff_reconnect() {
    let mut bad = Vec::new();
    for t in (0..=4000).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        slow(&world, 300);
        lock(&world).fail_set_leds = 1;
        apply(&tx, 100); // fails after 300 ms: stash + reconnect 1 s later
        ms(t).await;
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("backoff-reconnect", &bad);
}

/// Stash present, the reconnect's take-over is in flight, quit, and the restore over that
/// (cancelled, possibly out-of-sync) connection fails once.
#[tokio::test(start_paused = true)]
async fn p7_sweep_quit_mid_retake_then_live_restore_fails() {
    let mut bad = Vec::new();
    for t in (0..=2500).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        lock(&world).fail_set_leds = 1;
        apply(&tx, 100); // fails at once: stash (Rainbow), reconnect in 1 s
        ms(50).await;
        slow(&world, 300);
        ms(t).await;
        lock(&world).fail_set_leds = 1; // the next write (End's live restore) fails
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((t, why));
        }
    }
    report_sweep("retake-then-failing-live-restore", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_end_racing_other_commands_same_tick() {
    let mut bad = Vec::new();
    for case in 0..8u64 {
        let world = World::new();
        let tx = start(&world);
        if case >= 4 {
            assert!(tx.send(connect_cmd()).is_ok());
            ms(100).await;
            apply(&tx, 200);
            ms(100).await;
        }
        slow(&world, 200);
        match case % 4 {
            0 => {
                assert!(tx.send(connect_cmd()).is_ok());
            }
            1 => {
                assert!(tx.send(Command::Disconnect).is_ok());
            }
            2 => {
                assert!(tx.send(connect_cmd()).is_ok());
                assert!(tx.send(connect_cmd()).is_ok());
                assert!(tx.send(Command::Disconnect).is_ok());
                assert!(tx.send(connect_cmd()).is_ok());
            }
            _ => {
                apply(&tx, 50);
                assert!(tx.send(connect_cmd()).is_ok());
                apply(&tx, 60);
            }
        }
        // End in the very same tick as the commands before it.
        if let Some(why) = quit_and_check(&world, &tx).await {
            bad.push((case, why));
        }
    }
    report_sweep("same-tick", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_double_end_second_replies_and_changes_nothing() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
    // The user changes the lighting themselves after the app let go.
    lock(&world).state.active = "Direct".to_owned();
    lock(&world).state.colors = vec![Color::new(7, 7, 7); 3];
    let took = quit(&tx).await;
    assert!(
        took < Duration::from_millis(100),
        "second End replies: {took:?}"
    );
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![Color::new(7, 7, 7); 3]),
        "second End must not restore again"
    );
}

#[tokio::test(start_paused = true)]
async fn p7_second_end_retries_a_restore_that_failed() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.connect_hangs = true;
    }
    let took = quit(&tx).await;
    assert!(took <= END_BUDGET + Duration::from_millis(50), "{took:?}");
    assert_eq!(shows(&world).0, "Direct", "could not restore");
    lock(&world).connect_hangs = false;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "second End restores");
}

#[tokio::test(start_paused = true)]
async fn p7_end_restore_fails_after_partial_apply() {
    // 0: mode switch refused; 1: mode switch ack lost; 2: final colour write fails;
    // 3: first write passes then mode refused twice (live + fresh).
    let mut bad = Vec::new();
    for case in 0..4u64 {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        {
            let mut w = lock(&world);
            match case {
                0 => w.fail_set_mode = 1,
                1 => w.hang_set_mode = 1,
                2 => {
                    w.pass_set_leds_first = 1;
                    w.fail_set_leds = 1;
                }
                _ => w.fail_set_mode = 2,
            }
        }
        let took = quit(&tx).await;
        let now = shows(&world);
        if case == 3 {
            // Unrestorable within this End; a second End must finish it.
            quit(&tx).await;
        }
        let end = shows(&world);
        if end != original_state() || took > END_BUDGET + Duration::from_millis(50) {
            bad.push((
                case,
                format!("took {took:?}; after first End {now:?}; final {end:?}"),
            ));
        }
    }
    report_sweep("partial-apply", &bad);
}

#[tokio::test(start_paused = true)]
async fn p7_disconnect_fails_then_reconnect_then_disconnect_restores_original() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(100).await;
    assert_eq!(shows(&world).0, "Direct");
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 100);
    ms(100).await;
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(100).await;
    assert_eq!(shows(&world), original_state());
    // Stash must be gone now: a later quit must not restore a second time.
    lock(&world).state.active = "Direct".to_owned();
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Direct", "stash restored twice");
}

#[tokio::test(start_paused = true)]
async fn p7_stale_stash_after_failed_disconnect_overrides_later_user_change() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok()); // lighting disabled; restore failed
    ms(100).await;
    // Much later the user sets their own lighting in OpenRGB.
    ms(600_000).await;
    lock(&world).state.active = "Direct".to_owned();
    lock(&world).state.colors = vec![Color::new(7, 7, 7); 3];
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![Color::new(7, 7, 7); 3]),
        "the user's later change wins over the stale stash"
    );
}

#[tokio::test(start_paused = true)]
async fn p7_end_without_restore_then_nothing_runs() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    let (done, replied) = std::sync::mpsc::channel();
    assert!(
        tx.send(Command::End {
            restore: false,
            done: Some(done)
        })
        .is_ok()
    );
    ms(100).await;
    assert!(replied.try_recv().is_ok());
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![APP; 3]),
        "restore off: left as is"
    );
    assert!(tx.send(connect_cmd()).is_ok());
    apply(&tx, 5);
    ms(5000).await;
    assert_eq!(shows(&world), ("Direct".to_owned(), vec![APP; 3]));
}

/// q7: like the retake sweep, but classify: after a second End, is the original still recoverable?
#[tokio::test(start_paused = true)]
async fn q7_classify_retake_sweep() {
    let mut prev = String::new();
    for t in (0..=2500).step_by(25) {
        let world = World::new();
        let tx = start(&world);
        assert!(tx.send(connect_cmd()).is_ok());
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        lock(&world).fail_set_leds = 1;
        apply(&tx, 100);
        ms(50).await;
        slow(&world, 300);
        ms(t).await;
        lock(&world).fail_set_leds = 1;
        quit(&tx).await;
        let first = shows(&world).0;
        quit(&tx).await;
        let second = shows(&world).0;
        let class = format!("after End: {first}; after a 2nd End: {second}");
        if class != prev {
            println!("CLASS from t={t}ms: {class}");
            prev.clone_from(&class);
        }
        assert_eq!(first, "Rainbow", "t={t}ms: {class}");
    }
}

/// q7: quit during the backoff with only a stash; the single write on the fresh connection fails.
#[tokio::test(start_paused = true)]
async fn q7_stash_only_quit_one_failed_write_is_not_retried() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 100); // fails: stash, backoff
    ms(100).await;
    lock(&world).fail_set_leds = 1;
    let took = quit(&tx).await;
    println!(
        "INFO stash-only: End took {took:?}, device shows {:?}",
        shows(&world).0
    );
    assert_eq!(shows(&world), original_state());
}
