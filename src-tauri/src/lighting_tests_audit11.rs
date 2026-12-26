//! The round-11 audit probes, kept as regression tests: a pending stash is never written to the
//! device the app is driving, quit is fair to every stash, and the app's own frame never counts
//! as the restored original.

use super::*;

fn original_state() -> (String, Vec<Color>) {
    ("Rainbow".to_owned(), vec![ORIGINAL; 3])
}

fn apply(tx: &mpsc::UnboundedSender<Command>, c: u8) {
    assert!(tx.send(Command::Apply(vec![Rgb::new(c, 0, 0); 3])).is_ok());
}

async fn ms(n: u64) {
    tokio::time::sleep(Duration::from_millis(n)).await;
}

async fn session(world: &Arc<Mutex<World>>) -> mpsc::UnboundedSender<Command> {
    let tx = start(world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    assert_eq!(shows(world).0, "Direct");
    tx
}

fn first_keyboard() -> Command {
    Command::Connect {
        host: "127.0.0.1".to_owned(),
        port: 6742,
        device: None,
    }
}

fn start_many(worlds: &[&Arc<Mutex<World>>]) -> mpsc::UnboundedSender<Command> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(
        Fake(worlds.iter().map(|w| Arc::clone(w)).collect()),
        rx,
        |_: Report| {},
    ));
    tx
}

/// Q1: two identical keyboards (same name, empty serials). A's restore fails and A is unplugged;
/// the reconnect takes B over. A's stash must not be written onto B, then or at quit. A may be
/// plugged in again before that, under `returns` (or stay away).
async fn twins(returns: Option<&str>) {
    let a = World::new();
    let b = World::new();
    {
        let mut w = lock(&b);
        w.ident.location = "HID: /dev/hidraw2".to_owned();
        w.rank = 1;
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(90, 90, 90); 3];
        w.state.modes.push(mode("Static", false, false));
    }
    let b_before = shows(&b);
    let tx = start_many(&[&a, &b]);
    assert!(tx.send(first_keyboard()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        // A dies and is unplugged: only B is left under that name.
        let mut w = lock(&a);
        w.fail_set_leds = 1;
        w.ident.name = "unplugged".to_owned();
        w.rank = 99;
    }
    apply(&tx, 100);
    ms(1500).await; // reconnected: B is the first keyboard now
    apply(&tx, 150);
    ms(100).await;
    let app_frame = ("Direct".to_owned(), vec![Color::new(150, 0, 0); 3]);
    assert_eq!(shows(&b), app_frame, "B's live session goes on undisturbed");
    if let Some(location) = returns {
        let mut w = lock(&a);
        w.ident.name = "Fake Keyboard".to_owned();
        w.ident.location = location.to_owned();
    }
    quit(&tx).await;
    assert_eq!(shows(&b), b_before, "B must get its own lighting back");
    if returns.is_some() {
        assert_eq!(shows(&a), original_state(), "A must get its lighting back");
    }
}

#[tokio::test(start_paused = true)]
async fn q1_a_twin_keyboard_does_not_get_the_gone_twins_stash() {
    twins(Some("HID: /dev/hidraw1")).await;
}

#[tokio::test(start_paused = true)]
async fn q1b_the_gone_twin_returns_elsewhere() {
    twins(Some("HID: /dev/hidraw7")).await;
}

#[tokio::test(start_paused = true)]
async fn q1c_the_gone_twin_stays_away() {
    twins(None).await;
}

/// Q2: the keyboard is re-plugged (new hidraw node, hardware default state) while the worker is
/// in backoff; the automatic reconnect takes it over again. Quit must restore the original.
#[tokio::test(start_paused = true)]
async fn q2_replug_then_auto_reconnect_still_restores_the_original() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.ident.location = "HID: /dev/hidraw4".to_owned();
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(9, 9, 9); 3];
    }
    apply(&tx, 100);
    ms(1500).await; // auto reconnect took it over under its new location
    let during = shows(&world);
    apply(&tx, 150);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(
        during.0, "Direct",
        "the live session was knocked out of Direct"
    );
    assert_eq!(shows(&world), original_state());
}

/// Q2b: as Q2, but no frame is written after the reconnect.
#[tokio::test(start_paused = true)]
async fn q2b_replug_then_auto_reconnect_no_frames() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.ident.location = "HID: /dev/hidraw4".to_owned();
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(9, 9, 9); 3];
    }
    apply(&tx, 100);
    ms(1500).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

/// Q3: the same server under another spelling of the host while a stash is pending.
async fn respelled(host: &str) {
    let world = World::new();
    let tx = session(&world).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 100); // stash, backoff
    ms(100).await;
    assert!(
        tx.send(Command::Connect {
            host: host.to_owned(),
            port: 6742,
            device: Some("kbd".to_owned()),
        })
        .is_ok()
    );
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    let app_frame = ("Direct".to_owned(), vec![Color::new(150, 0, 0); 3]);
    assert_eq!(shows(&world), app_frame, "{host}: the session goes on");
    lock(&world).fail_set_leds = 1; // even if the live restore fails
    quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "{host}");
}

#[tokio::test(start_paused = true)]
async fn q3_another_spelling_of_the_host_keeps_the_original() {
    respelled("localhost").await;
}

/// The two names cannot be known to be one server.
#[tokio::test(start_paused = true)]
async fn q3b_a_host_name_instead_of_the_address_keeps_the_original() {
    respelled("my-pc.lan").await;
}

/// Restoring another controller's stash must not hand the UI that controller's LED map.
#[tokio::test(start_paused = true)]
async fn a_pending_restore_does_not_report_its_device_as_the_selected_one() {
    let (a, b) = (World::new(), World::new());
    {
        let mut w = lock(&b);
        w.ident.name = "Other Keyboard".to_owned();
        w.rank = 1;
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let maps = Arc::new(Mutex::new(0u32));
    let seen = Arc::clone(&maps);
    let fake = Fake(vec![Arc::clone(&a), Arc::clone(&b)]);
    tokio::spawn(run(fake, rx, move |r: Report| {
        if matches!(r, Report::Device { .. }) {
            *seen.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        }
    }));
    assert!(tx.send(first_keyboard()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    lock(&a).fail_set_leds = 1;
    apply(&tx, 100); // A's stash, backoff
    ms(100).await;
    lock(&a).rank = 9; // the reconnect takes B
    let count = || *maps.lock().unwrap_or_else(PoisonError::into_inner);
    let before = count();
    ms(1500).await;
    assert_eq!(shows(&a), original_state(), "A restored meanwhile");
    assert_eq!(shows(&b).0, "Direct", "B is driven");
    assert_eq!(count() - before, 1, "only B's map");
}

/// Q4: quit with N pending stashes, the first ones on controllers that never answer: does the
/// last (healthy) one get an attempt within the budget?
async fn starved(hung: usize) -> (bool, Duration) {
    let mut worlds: Vec<Arc<Mutex<World>>> = Vec::new();
    for i in 0..=hung {
        let w = World::new();
        {
            let mut g = lock(&w);
            g.ident.name = format!("kbd{i}");
            g.ident.location = format!("HID: /dev/hidraw{i}");
            g.rank = u32::try_from(i).unwrap_or(0) + 10;
        }
        worlds.push(w);
    }
    let refs: Vec<&Arc<Mutex<World>>> = worlds.iter().collect();
    let tx = start_many(&refs);
    // One session per controller; each ends with a restore that fails, leaving a stash.
    for w in &worlds {
        lock(w).rank = 0;
        assert!(tx.send(first_keyboard()).is_ok());
        ms(30_000).await;
        apply(&tx, 200);
        ms(100).await;
        assert_eq!(shows(w).0, "Direct");
        let mut g = lock(w);
        g.fail_set_leds = 1;
        g.connect_hangs = true;
        g.rank = 500;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(20_000).await;
    // The last controller's server answers again; the others stay stuck.
    let last = &worlds[hung];
    lock(last).connect_hangs = false;
    let took = quit(&tx).await;
    (shows(last) == original_state(), took)
}

#[tokio::test(start_paused = true)]
async fn q4_every_pending_stash_gets_an_attempt_at_quit() {
    let mut bad = Vec::new();
    for hung in [1usize, 2, 3, 4, 6] {
        let (restored, took) = starved(hung).await;
        assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
        if !restored {
            bad.push(hung);
        }
    }
    assert!(
        bad.is_empty(),
        "healthy stash never restored behind {bad:?} stuck ones"
    );
}

/// Q5: the late-landing check accepts a device that shows the app's own (near) frame in the
/// original mode: a dim per-LED original, an app frame within the colour tolerance of it.
#[tokio::test(start_paused = true)]
async fn q5_the_already_restored_check_does_not_accept_the_app_frame() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(12, 12, 12); 3];
    }
    let before = shows(&world);
    let tx = session(&world).await;
    apply(&tx, 0); // all LEDs off
    ms(100).await;
    lock(&world).fail_set_leds = 1; // the live restore fails once
    quit(&tx).await;
    assert_eq!(shows(&world), before);
}

/// Q6: a failed Disconnect, then lighting on again for the same device: no background retry
/// touches the device during the session.
#[tokio::test(start_paused = true)]
async fn q6_no_background_retry_during_a_live_session() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(500).await;
    assert!(tx.send(connect_cmd()).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    lock(&world).connects.clear();
    ms(180_000).await;
    let connects = lock(&world).connects.len();
    let shown = shows(&world);
    assert_eq!(connects, 0);
    assert_eq!(shown.0, "Direct");
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

/// Q7: nothing connects after an End, whatever is still pending.
#[tokio::test(start_paused = true)]
async fn q7_no_retries_after_end() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1_000_000;
        w.refuse = true;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(3000).await; // a background retry is scheduled
    quit(&tx).await;
    lock(&world).connects.clear();
    assert!(tx.send(connect_cmd()).is_ok());
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(600_000).await;
    let connects = lock(&world).connects.len();
    assert_eq!(connects, 0);
}

/// Q8: End arrives while a background retry is in flight (stuck connect): it is cancelled and
/// the quit restores within its budget.
#[tokio::test(start_paused = true)]
async fn q8_end_during_a_background_retry() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.connect_hangs = true;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(3700).await; // 1.5 s fresh try + 2 s pause: the first background retry is in flight
    lock(&world).connect_hangs = false;
    let took = quit(&tx).await;
    assert_eq!(shows(&world), original_state());
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
}

/// Q9: the background schedule after a failed Disconnect: 2 s, 5 s, 15 s, then every 30 s.
#[tokio::test(start_paused = true)]
async fn q9_background_schedule() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1_000_000;
        w.refuse = true;
        w.connects.clear();
    }
    let t0 = tokio::time::Instant::now();
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(120_000).await;
    let offsets: Vec<u128> = lock(&world)
        .connects
        .iter()
        .map(|t| t.duration_since(t0).as_millis())
        .collect();
    assert_eq!(offsets, [0, 2000, 7000, 22000, 52000, 82000, 112_000]);
}

/// Q11: many controllers failing in turn: every host name is a stash of
/// its own, and they all hold the original.
#[tokio::test(start_paused = true)]
async fn q11_many_host_names_all_keep_the_original() {
    let world = World::new();
    let tx = start(&world);
    lock(&world).connects.clear();
    for i in 0..40u32 {
        assert!(
            tx.send(Command::Connect {
                host: format!("host{i}"),
                port: 6742,
                device: None,
            })
            .is_ok()
        );
        ms(200).await;
        apply(&tx, 200);
        ms(100).await;
        {
            let mut w = lock(&world);
            w.fail_set_leds = 1;
            w.fail_connect = 1_000;
        }
        apply(&tx, 100);
        ms(100).await;
        lock(&world).fail_connect = 0;
    }
    lock(&world).fail_connect = 3;
    let took = quit(&tx).await;
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
    assert_eq!(shows(&world), original_state());
}
