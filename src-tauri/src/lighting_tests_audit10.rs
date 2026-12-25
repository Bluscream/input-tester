//! The round-10 audit probes, kept as regression tests: the quit's retry schedule, stashes per
//! controller, restarts into stored modes, re-plugged controllers, retries while the app runs,
//! and the bounds. A child module of the lighting tests, using their fake device and helpers.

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

/// P1a: where the quit's attempts actually start when every connect is refused at once.
#[tokio::test(start_paused = true)]
async fn p1a_fast_refusals_use_the_whole_budget() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1000;
        w.refuse = true;
        w.connects.clear();
    }
    let t0 = tokio::time::Instant::now();
    let took = quit(&tx).await;
    let offsets: Vec<u128> = lock(&world)
        .connects
        .iter()
        .map(|t| t.duration_since(t0).as_millis())
        .collect();
    println!("P1a connect offsets (ms): {offsets:?}; quit took {took:?}");
    assert!(
        took <= END_BUDGET + Duration::from_millis(20),
        "took {took:?}"
    );
    let last = offsets.last().copied().unwrap_or(0);
    assert!(
        last >= 3000,
        "last attempt at {last} ms: nothing is tried in the last {} ms of the budget ({offsets:?})",
        5000 - last
    );
}

/// P1b: `OpenRGB` refuses connections until `back` ms into the quit, then works.
async fn outage(back: u64) -> ((String, Vec<Color>), Duration) {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1000;
        w.refuse = true;
    }
    let w2 = Arc::clone(&world);
    tokio::spawn(async move {
        ms(back).await;
        lock(&w2).fail_connect = 0;
    });
    let took = quit(&tx).await;
    (shows(&world), took)
}

#[tokio::test(start_paused = true)]
async fn p1b_a_server_back_within_the_budget_is_reached() {
    let mut bad = Vec::new();
    for back in [200u64, 1000, 1900, 2100, 2600, 3200, 3400, 4000] {
        let (shown, took) = outage(back).await;
        println!(
            "P1b back at {back} ms: took {took:?}, restored={}",
            shown == original_state()
        );
        if shown != original_state() {
            bad.push(back);
        }
    }
    assert!(
        bad.is_empty(),
        "not restored when the server came back at (ms): {bad:?}"
    );
}

/// P2: a reconnect that resolves "first keyboard" to another controller adopts the stash.
#[tokio::test(start_paused = true)]
async fn p2_a_reconnect_to_another_first_keyboard_does_not_adopt_the_stash() {
    let a = World::new();
    let b = World::new();
    {
        let mut w = lock(&b);
        w.ident.name = "Other Keyboard".to_owned();
        w.ident.location = "HID: /dev/hidraw7".to_owned();
        w.rank = 1;
        w.state.colors = vec![Color::new(5, 5, 5); 3];
    }
    let b_before = shows(&b);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(
        Fake(vec![Arc::clone(&a), Arc::clone(&b)]),
        rx,
        |_: Report| {},
    ));
    assert!(tx.send(first_keyboard()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    // The connection dies (OpenRGB restarts); B is the first keyboard afterwards.
    lock(&a).fail_set_leds = 1;
    lock(&a).rank = 2;
    apply(&tx, 100); // fails: stash, reconnect in 1 s
    ms(1500).await; // the automatic reconnect took over B
    println!("P2 after reconnect: A={:?} B={:?}", shows(&a), shows(&b));
    quit(&tx).await;
    println!("P2 after quit: A={:?} B={:?}", shows(&a), shows(&b));
    assert_eq!(
        shows(&b),
        b_before,
        "B must get its own lighting back, not A's"
    );
    assert_eq!(shows(&a), original_state(), "A must get its lighting back");
}

/// P3: picking another device entry while `OpenRGB` is briefly down drops the stash for good.
#[tokio::test(start_paused = true)]
async fn p3_switching_target_while_the_server_is_down_keeps_the_stash() {
    let world = World::new();
    let tx = session(&world).await; // target Some("kbd")
    lock(&world).fail_set_leds = 1;
    apply(&tx, 100); // fails: stash, backoff
    ms(100).await;
    lock(&world).fail_connect = 1; // one refused connection
    lock(&world).refuse = true;
    // Same server, same physical keyboard, selected as "first keyboard" now.
    assert!(tx.send(first_keyboard()).is_ok());
    ms(2500).await;
    println!("P3 before quit: {:?}", shows(&world));
    quit(&tx).await;
    println!("P3 after quit: {:?}", shows(&world));
    assert_eq!(
        shows(&world),
        original_state(),
        "the original lighting is lost"
    );
}

/// P6: a restart into a stored mode whose buffer equals the original colours (a profile that
/// is loaded at start) is taken for a user change.
#[tokio::test(start_paused = true)]
async fn p6_a_restart_into_a_stored_mode_with_the_profile_colours_keeps_the_stash() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.state.modes.push(mode("Wave", false, false));
        w.state.modes.push(mode("Static", false, false));
        w.state.active = "Static".to_owned(); // the user's own choice before the test
    }
    let tx = session(&world).await;
    {
        // OpenRGB restarted and loaded its profile: mode Wave, the same colour buffer.
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.state.active = "Wave".to_owned();
        w.state.colors = vec![ORIGINAL; 3];
    }
    apply(&tx, 100);
    ms(100).await;
    quit(&tx).await;
    println!("P6 after quit: {:?}", shows(&world));
    assert_eq!(shows(&world), ("Static".to_owned(), vec![ORIGINAL; 3]));
}

/// P6b: the same, but the hardware-read buffer still shows the app's last frame.
#[tokio::test(start_paused = true)]
async fn p6b_a_restart_into_a_stored_mode_with_the_app_frame_keeps_the_stash() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.state.modes.push(mode("Wave", false, false));
        w.state.modes.push(mode("Static", false, false));
        w.state.active = "Static".to_owned();
    }
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.state.active = "Wave".to_owned(); // colours stay: the app's frame (200,0,0)
    }
    apply(&tx, 100);
    ms(100).await;
    quit(&tx).await;
    println!("P6b after quit: {:?}", shows(&world));
    assert_eq!(shows(&world), ("Static".to_owned(), vec![ORIGINAL; 3]));
}

/// P7, documented behaviour: frames are written in whatever mode the device is in. The app
/// owns the device in its live mode for the session; an outside mode switch mid-session is not
/// supported (reading the state for every frame would halve the frame rate), and such a switch
/// is noticed at quit instead (the user's mode is left in place).
#[tokio::test(start_paused = true)]
async fn p7_documented_apply_writes_in_whatever_mode_the_device_is_in() {
    let world = World::new();
    lock(&world).state.modes.push(mode("Wave", false, false));
    let tx = session(&world).await;
    lock(&world).state.active = "Wave".to_owned();
    lock(&world).effect_writes = 0;
    for c in 1..6 {
        apply(&tx, c * 10);
        ms(50).await;
    }
    let writes = lock(&world).effect_writes;
    assert_eq!(writes, 5, "every frame is written");
    quit(&tx).await;
    assert_eq!(
        shows(&world).0,
        "Wave",
        "the mode the user picked is left at quit"
    );
}

/// P17: the stashed controller comes back under another hidraw node (re-plugged).
#[tokio::test(start_paused = true)]
async fn p17_a_replugged_controller_is_still_restored() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.ident.location = "HID: /dev/hidraw4".to_owned();
    }
    apply(&tx, 100);
    ms(100).await;
    let took = quit(&tx).await;
    println!("P17 after quit ({took:?}): {:?}", shows(&world));
    assert_eq!(shows(&world), original_state());
}

/// P18: Disconnect whose restore fails; the lighting is restored once the server is back,
/// without waiting for quit.
#[tokio::test(start_paused = true)]
async fn p18_a_failed_disconnect_restore_is_retried_before_quit() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(120_000).await; // two minutes later the server has long been back
    println!("P18 two minutes after Disconnect: {:?}", shows(&world));
    assert_eq!(shows(&world), original_state());
}

/// P19: the overall bound with every step hanging, and a second End.
#[tokio::test(start_paused = true)]
async fn p19_quit_is_bounded_when_everything_hangs() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.hang_set_leds = 1000;
        w.connect_hangs = true;
    }
    let took = quit(&tx).await;
    println!("P19 quit with everything hanging took {took:?}");
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
}

/// P20: quit while the worker waits in a slow Apply behind a queue of frames.
#[tokio::test(start_paused = true)]
async fn p20_quit_behind_slow_frames_restores_within_budget() {
    let world = World::new();
    let tx = session(&world).await;
    lock(&world).set_leds_delay = Duration::from_millis(900);
    for c in 0..50 {
        apply(&tx, c);
    }
    ms(10).await;
    let took = quit(&tx).await;
    println!("P20 took {took:?}: {:?}", shows(&world));
    assert_eq!(shows(&world), original_state());
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
}

/// P21: an LED-count change on reconnect, then quit: what maps is restored, nothing else.
#[tokio::test(start_paused = true)]
async fn p21_led_count_shrinks_then_grows() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.state.colors = vec![Color::new(0, 0, 0); 5];
        w.state.active = "Direct".to_owned();
    }
    apply(&tx, 100);
    ms(1500).await; // reconnected with 5 LEDs
    quit(&tx).await;
    let (m, c) = shows(&world);
    println!("P21 after quit: {m} {c:?}");
    assert_eq!(m, "Rainbow");
    assert_eq!(c[..3], [ORIGINAL; 3]);
}

/// Nit 8b: a restore whose writes land but whose acknowledgement never comes (each attempt
/// times out) is recognised on the next attempt, which finds the device already showing its
/// lighting and stops retrying.
#[tokio::test(start_paused = true)]
async fn a_restore_that_landed_after_its_timeout_counts_as_restored() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1; // the live restore fails
        w.hang_set_mode = 100; // every mode switch lands, then never answers
        w.connects.clear();
    }
    let took = quit(&tx).await;
    assert_eq!(shows(&world), original_state());
    let connects = lock(&world).connects.len();
    assert!(
        connects <= 2,
        "{connects} connections: retried although already restored"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
}
