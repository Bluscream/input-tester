//! The auditors' probe tests (rounds 6 and 7), kept as regression tests. A child module of
//! the lighting tests, using their fake device and helpers.

use super::*;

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

// ---- audit round 7: the auditor's probes, adopted -----------------------------------------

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
async fn p7_a_failed_disconnect_is_restored_in_the_background_and_a_later_change_stays() {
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
    // Round 10: the background retry restored the original within seconds of the Disconnect.
    assert_eq!(
        shows(&world),
        original_state(),
        "restored before the user's change"
    );
    lock(&world).state.active = "Direct".to_owned();
    lock(&world).state.colors = vec![Color::new(7, 7, 7); 3];
    quit(&tx).await;
    // Nothing is pending any more, so the user's later change stays.
    assert_eq!(
        shows(&world),
        ("Direct".to_owned(), vec![Color::new(7, 7, 7); 3])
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
async fn q7_stash_only_quit_retries_after_a_failed_write() {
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
