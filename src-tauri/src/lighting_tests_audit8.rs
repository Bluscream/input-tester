//! The round-8 audit probes, kept as regression tests: `OpenRGB` restarts, rounding devices,
//! devices that load colours on the mode switch, frame history, user changes, quit retries.
//! A child module of the lighting tests, using their fake device and helpers.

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

const BLACK: Color = Color::new(0, 0, 0);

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

/// `OpenRGB` restarted: the old connection is dead (next write fails) and the device reports
/// `mode` with `colour` in its buffer.
fn restart(world: &Arc<Mutex<World>>, mode: &str, colour: Color) {
    let mut w = lock(world);
    w.fail_set_leds = 1;
    mode.clone_into(&mut w.state.active);
    w.state.colors = vec![colour; 3];
}

// ---- OpenRGB restart semantics ---------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn r8_restart_generic_default_mode_reconnect_then_quit() {
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Direct", BLACK); // generic controller: default mode, empty buffer
    apply(&tx, 100); // fails: stash, reconnect in 1 s
    ms(1300).await;
    apply(&tx, 50);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "original lost after restart"
    );
}

#[tokio::test(start_paused = true)]
async fn r8_restart_generic_default_mode_quit_during_backoff() {
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Direct", BLACK);
    apply(&tx, 100);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "original not restored");
}

#[tokio::test(start_paused = true)]
async fn r8_restart_generic_default_mode_quit_without_any_frame() {
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Direct", BLACK);
    quit(&tx).await; // the live restore fails on the dead connection
    assert_eq!(shows(&world), original_state(), "original not restored");
}

#[tokio::test(start_paused = true)]
async fn r8_restart_mk104_like_stored_mode_black_buffer_mode_kept() {
    // EVision V2: after a restart the controller reads the hardware's stored mode, buffer empty.
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Rainbow", BLACK);
    apply(&tx, 100);
    ms(1300).await;
    apply(&tx, 50);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Rainbow", "mode after restart + quit");
}

#[tokio::test(start_paused = true)]
async fn r8_restart_mk104_like_stored_mode_black_buffer_colours_kept() {
    let world = World::new();
    let tx = session(&world).await;
    restart(&world, "Rainbow", BLACK);
    apply(&tx, 100);
    ms(1300).await;
    apply(&tx, 50);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "colour buffer after restart + quit"
    );
}

// ---- colour rounding -------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn r8_rounding_control_plain_quit_restores() {
    let world = World::new();
    lock(&world).round_mask = 0xF8;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 203);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), ("Rainbow".to_owned(), vec![BLACK; 3]));
}

#[tokio::test(start_paused = true)]
async fn r8_rounding_failed_disconnect_then_quit() {
    let world = World::new();
    lock(&world).round_mask = 0xF8;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 203); // the device reports 200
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
    assert_eq!(
        shows(&world).0,
        "Rainbow",
        "a rounding device loses its stash"
    );
}

#[tokio::test(start_paused = true)]
async fn r8_rounding_backoff_reconnect_then_quit() {
    let world = World::new();
    lock(&world).round_mask = 0xF8;
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 203);
    ms(100).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 101); // fails: stash, reconnect in 1 s
    ms(1300).await;
    quit(&tx).await;
    assert_eq!(
        shows(&world).0,
        "Rainbow",
        "a rounding device loses its original"
    );
}

// ---- a device whose switch to the live mode changes the reported colours --------------------

#[tokio::test(start_paused = true)]
async fn r8_loading_device_control_plain_quit_restores() {
    let world = World::new();
    lock(&world).direct_loads = Some(Color::new(9, 9, 9));
    let tx = session(&world).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

#[tokio::test(start_paused = true)]
async fn r8_loading_device_take_over_ack_lost_quit_during_backoff() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.direct_loads = Some(Color::new(9, 9, 9));
        w.hang_set_mode = 1;
    }
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(CONNECT_TIMEOUT + Duration::from_millis(100)).await;
    assert_eq!(shows(&world).0, "Direct", "the device was switched");
    quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "v0.1.10 restored this");
}

#[tokio::test(start_paused = true)]
async fn r8_loading_device_take_over_ack_lost_reconnect_then_quit() {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.direct_loads = Some(Color::new(9, 9, 9));
        w.hang_set_mode = 1;
    }
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    tokio::time::sleep(CONNECT_TIMEOUT + Duration::from_millis(1300)).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state(), "v0.1.10 restored this");
}

#[tokio::test(start_paused = true)]
async fn r8_loading_device_first_frame_fails_reconnect_then_quit() {
    let world = World::new();
    lock(&world).direct_loads = Some(Color::new(9, 9, 9));
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 200); // the very first frame fails
    ms(1300).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

// ---- frame history ---------------------------------------------------------------------------

/// Three reconnects in a row whose first write does not get through: the frame the device
/// still shows drops out of the 3-frame history.
#[tokio::test(start_paused = true)]
async fn r8_history_rotates_past_the_shown_frame() {
    let world = World::new();
    let tx = session(&world).await; // shows frame 200
    for (n, c) in [100u8, 101, 102].into_iter().enumerate() {
        lock(&world).fail_set_leds = 1;
        apply(&tx, c);
        ms(1300).await;
        assert_eq!(
            shows(&world),
            ("Direct".to_owned(), vec![APP; 3]),
            "cycle {n}: still the old frame"
        );
    }
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "after 3 failed first writes"
    );
}

#[tokio::test(start_paused = true)]
async fn r8_history_two_failed_first_writes_still_fine() {
    let world = World::new();
    let tx = session(&world).await;
    for c in [100u8, 101] {
        lock(&world).fail_set_leds = 1;
        apply(&tx, c);
        ms(1300).await;
    }
    quit(&tx).await;
    assert_eq!(shows(&world), original_state());
}

// ---- user change versus a stale stash --------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn r8_known_false_keep_user_picks_another_mode_during_backoff() {
    let world = World::new();
    lock(&world).state.modes.push(mode("Static", false, false));
    let tx = session(&world).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 100); // stash, reconnect in 1 s
    ms(200).await;
    lock(&world).state.active = "Static".to_owned(); // the user, in OpenRGB
    ms(1100).await;
    assert_eq!(shows(&world).0, "Direct", "lighting is still on: re-taken");
    quit(&tx).await;
    // Round 10: what the reconnect reads follows a failure (OpenRGB may have restarted into a
    // stored mode), so it is no evidence; the original comes back (documented false keep).
    assert_eq!(shows(&world), original_state());
}

#[tokio::test(start_paused = true)]
async fn r8_known_false_keep_user_picks_another_mode_after_a_failed_disconnect() {
    let world = World::new();
    lock(&world).state.modes.push(mode("Static", false, false));
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(100).await;
    lock(&world).state.active = "Static".to_owned();
    quit(&tx).await;
    // Round 10: seen over a fresh connection after a failure, so no evidence; the original comes
    // back (documented false keep).
    assert_eq!(shows(&world), original_state());
}

/// The user puts the original mode back by hand; the buffer still holds the app's frame.
#[tokio::test(start_paused = true)]
async fn r8_user_reselects_original_mode_quit_does_not_leave_live_mode() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(100).await;
    lock(&world).state.active = "Rainbow".to_owned();
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Rainbow");
}

/// The user sets, in the live mode, colours that equal the device's old original colours: the
/// stash is kept and the original mode comes back at quit. The documented, accepted false keep
/// of `Stash::still_ours` (audit round 8, finding 4: not fixed, by design).
#[tokio::test(start_paused = true)]
async fn r8_known_false_keep_user_sets_the_original_colours_in_the_live_mode() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.fail_connect = 1;
    }
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(600_000).await;
    lock(&world).state.colors = vec![ORIGINAL; 3]; // the user, in Direct
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "kept: indistinguishable from ours"
    );
}

// ---- the quit-time retry under failure patterns ----------------------------------------------

#[tokio::test(start_paused = true)]
async fn r8_retry_failing_connects() {
    let mut bad = Vec::new();
    for k in 1..=6u32 {
        let world = World::new();
        let tx = session(&world).await;
        {
            let mut w = lock(&world);
            w.fail_set_leds = 1;
            w.fail_connect = k;
        }
        let took = quit(&tx).await;
        let first = shows(&world);
        lock(&world).fail_connect = 0;
        let took2 = quit(&tx).await;
        let second = shows(&world);
        println!(
            "R8 connects k={k}: End {took:?} -> {}; 2nd End {took2:?} -> {}",
            first.0, second.0
        );
        if took > END_BUDGET + Duration::from_millis(50) {
            bad.push(format!("k={k}: took {took:?}"));
        }
        if k <= 3 && first != original_state() {
            bad.push(format!("k={k}: not restored by the first End: {first:?}"));
        }
        if second != original_state() {
            bad.push(format!("k={k}: unrecoverable: {second:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[tokio::test(start_paused = true)]
async fn r8_retry_sweep_slow_and_failing_writes() {
    let mut bad = Vec::new();
    let mut max = Duration::ZERO;
    let (mut first_ok, mut second_ok) = (0, 0);
    for k in 1..=5u32 {
        for d in (0..=1600u64).step_by(50) {
            let world = World::new();
            let tx = session(&world).await;
            {
                let mut w = lock(&world);
                w.fail_set_leds = k;
                w.connect_delay = Duration::from_millis(d);
                w.set_mode_delay = Duration::from_millis(d);
                w.set_leds_delay = Duration::from_millis(d);
            }
            let took = quit(&tx).await;
            max = max.max(took);
            let first = shows(&world);
            if took > END_BUDGET + Duration::from_millis(50) {
                bad.push(format!("k={k} d={d}: took {took:?}"));
            }
            if first == original_state() {
                first_ok += 1;
                continue;
            }
            {
                let mut w = lock(&world);
                w.fail_set_leds = 0;
                w.connect_delay = Duration::ZERO;
                w.set_mode_delay = Duration::ZERO;
                w.set_leds_delay = Duration::ZERO;
            }
            quit(&tx).await;
            let second = shows(&world);
            if second == original_state() {
                second_ok += 1;
            } else {
                bad.push(format!(
                    "k={k} d={d}: unrecoverable; first {first:?}, second {second:?}"
                ));
            }
        }
    }
    println!("R8 sweep: first End restored {first_ok}, second End {second_ok}, max End {max:?}");
    assert!(bad.is_empty(), "{} cases:\n{}", bad.len(), bad.join("\n"));
}

#[tokio::test(start_paused = true)]
async fn r8_retry_mode_switch_ack_lost_on_every_connection() {
    let world = World::new();
    let tx = session(&world).await;
    lock(&world).hang_set_mode = 10;
    let took = quit(&tx).await;
    println!("R8 ack-lost: End took {took:?}, shows {:?}", shows(&world));
    assert!(took <= END_BUDGET + Duration::from_millis(50), "{took:?}");
    assert_eq!(shows(&world), original_state());
}

/// How many fresh connections does one quit open when the server accepts but the restore
/// keeps failing? (Each is a full client handshake against `OpenRGB`.)
#[tokio::test(start_paused = true)]
async fn r8_retry_counts_attempts_within_budget() {
    let world = World::new();
    let tx = session(&world).await;
    lock(&world).fail_set_leds = 100;
    let took = quit(&tx).await;
    let used = 100 - lock(&world).fail_set_leds;
    println!("R8 attempts: End took {took:?}, {used} failed writes (1 live + fresh ones)");
    assert!(took <= END_BUDGET + Duration::from_millis(50), "{took:?}");
    // Round 10: 1 live + 1 in end_with_retry + 9 retries (0.25 s, then every 0.5 s to 4.25 s).
    assert_eq!(used, 11, "attempts until the budget cannot fit another");
}

/// A quit's restore attempts are spread over the budget (250 ms, 1 s, 2 s apart), so an
/// `OpenRGB` that needs a few seconds to come back (a restart) is still reached.
#[tokio::test(start_paused = true)]
async fn r8_quit_retries_are_spread_over_the_budget() {
    let world = World::new();
    let tx = session(&world).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1; // the live restore fails
        w.fail_connect = 3; // and OpenRGB refuses the next three connections
        w.connects.clear();
    }
    let took = quit(&tx).await;
    assert_eq!(
        shows(&world),
        original_state(),
        "reached on the 4th connection"
    );
    let at = lock(&world).connects.clone();
    assert_eq!(at.len(), 4, "{at:?}");
    let gaps: Vec<Duration> = at.windows(2).map(|w| w[1] - w[0]).collect();
    // Round 10: the first retry 250 ms in, then one every 500 ms (or when the previous one
    // ended), until the budget cannot fit another.
    assert!(gaps[0] >= Duration::from_millis(250), "{gaps:?}");
    assert!(
        gaps[1..].iter().all(|g| *g >= Duration::from_millis(500)),
        "{gaps:?}"
    );
    assert!(took <= END_BUDGET, "{took:?}");
}
