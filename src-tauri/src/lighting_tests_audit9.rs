//! Round-9 tests: quit retries under latency, restarts that must not drop the stash, restores
//! that target the exact controller, and no colour writes in an effect mode. A child module of
//! the lighting tests, using their fake device and helpers.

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

/// A running session: connected, one frame written.
async fn session(world: &Arc<Mutex<World>>) -> mpsc::UnboundedSender<Command> {
    let tx = start(world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    assert_eq!(shows(world).0, "Direct");
    tx
}

/// `OpenRGB` restarted: the old connection is dead (the next write fails), and the device
/// reports `mode` with `colour` in its buffer.
fn restart(world: &Arc<Mutex<World>>, mode: &str, colour: Color) {
    let mut w = lock(world);
    w.fail_set_leds = 1;
    mode.clone_into(&mut w.state.active);
    let n = w.state.colors.len();
    w.state.colors = vec![colour; n];
}

// ---- item 1: retries scheduled against the deadline ---------------------------------------------

#[tokio::test(start_paused = true)]
async fn quit_retries_survive_latency() {
    let mut bad = Vec::new();
    for k in [2u32, 3] {
        for d in [200u64, 300, 800] {
            let world = World::new();
            let tx = session(&world).await;
            {
                let mut w = lock(&world);
                w.fail_set_leds = 1; // the live restore fails
                w.fail_connect = k; // then k refused connections, each taking d
                w.connect_delay = Duration::from_millis(d);
            }
            let took = quit(&tx).await;
            if shows(&world) != original_state() || took > END_BUDGET {
                bad.push(format!(
                    "k={k} d={d}ms: took {took:?}, shows {:?}",
                    shows(&world)
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[tokio::test(start_paused = true)]
async fn quit_retries_survive_a_hung_live_restore() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.hang_set_leds = 1; // the live restore hangs (cut at 1.5 s)
        w.fail_connect = 3;
        w.connect_delay = Duration::from_millis(200);
    }
    let took = quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "took {took:?}");
    assert!(took <= END_BUDGET, "{took:?}");
}

// ---- item 2: restarts are no evidence of a user change --------------------------------------

#[tokio::test(start_paused = true)]
async fn a_4_bit_device_keeps_its_stash() {
    let world = World::new();
    lock(&world).round_mask = 0xF0;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 203); // reads back as 192
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(100).await;
    assert_eq!(shows(&world).0, "Direct", "restore failed, stash kept");
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Rainbow");
}

/// A restart into a stored mode that is none of live, original or default.
fn with_stored_mode(world: &Arc<Mutex<World>>) {
    lock(world).state.modes.push(effect("Color Wheel"));
}

#[tokio::test(start_paused = true)]
async fn a_restart_into_a_stored_mode_keeps_the_stash_quit_during_backoff() {
    for buffer in [Color::new(0, 0, 0), Color::new(9, 60, 9)] {
        let world = World::new();
        with_stored_mode(&world);
        let tx = session(&world).await;
        restart(&world, "Color Wheel", buffer);
        apply(&tx, 100); // fails: stash, reconnect in 1 s
        ms(100).await;
        quit(&tx).await;
        assert_eq!(shows(&world).0, "Rainbow", "buffer {buffer:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_into_a_stored_mode_keeps_the_stash_across_a_reconnect() {
    let world = World::new();
    with_stored_mode(&world);
    let tx = session(&world).await;
    restart(&world, "Color Wheel", Color::new(9, 60, 9));
    apply(&tx, 100);
    ms(1300).await; // the reconnect takes the device over again
    apply(&tx, 50);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

#[tokio::test(start_paused = true)]
async fn a_restart_into_the_default_mode_with_a_buffer_keeps_the_stash() {
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Direct", Color::new(9, 60, 9)); // Direct is modes[0]
    apply(&tx, 100);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

#[tokio::test(start_paused = true)]
async fn a_restart_with_a_changed_led_count_restores_what_maps() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.state.colors = vec![Color::new(9, 9, 9); 4]; // a fourth LED appeared
    }
    apply(&tx, 100);
    ms(100).await;
    quit(&tx).await;
    let (mode, colors) = shows(&world);
    assert_eq!(mode, "Rainbow");
    assert_eq!(colors[..3], [ORIGINAL; 3], "the LEDs that map");
    assert_eq!(colors.len(), 4);
}

// ---- item 4: a restore targets the exact controller -----------------------------------------

#[tokio::test(start_paused = true)]
async fn a_restore_goes_to_the_stashed_controller_not_the_first_keyboard() {
    let a = World::new();
    let b = World::new();
    {
        let mut w = lock(&b);
        w.ident.name = "Other Keyboard".to_owned();
        w.ident.location = "HID: /dev/hidraw7".to_owned();
        w.rank = 1;
        w.state.colors = vec![Color::new(5, 5, 5); 3];
    }
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(
        Fake(vec![Arc::clone(&a), Arc::clone(&b)]),
        rx,
        |_: Report| {},
    ));
    // "First keyboard" (no device name) is A.
    let first = Command::Connect {
        host: "127.0.0.1".to_owned(),
        port: 6742,
        device: None,
    };
    assert!(tx.send(first).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&a);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok()); // restore fails: A's original is stashed
    ms(100).await;
    // B becomes the first keyboard (A re-plugged, reordered).
    lock(&a).rank = 2;
    quit(&tx).await;
    assert_eq!(shows(&a), original_state(), "A got its lighting back");
    assert_eq!(
        shows(&b),
        ("Rainbow".to_owned(), vec![Color::new(5, 5, 5); 3]),
        "B was not touched"
    );
}

// ---- item 5: no colour writes in an effect mode ---------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_device_that_restarted_into_an_effect_gets_no_colour_writes_there() {
    let world = World::new();
    // A stored hardware effect without per-LED colours.
    lock(&world).state.modes.push(mode("Wave", false, false));
    let tx = session(&world).await;
    restart(&world, "Wave", Color::new(0, 0, 0)); // restarted into it, empty buffer
    apply(&tx, 100); // fails: stash
    ms(100).await;
    lock(&world).effect_writes = 0;
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "restored once back in a per-LED mode"
    );
    let writes = lock(&world).effect_writes;
    assert_eq!(writes, 0, "LEDs written while in the effect mode");
}
