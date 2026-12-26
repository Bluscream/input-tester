//! The round-13 audit probes, kept as regression tests: which lighting wins when one keyboard is
//! reached under two host names, a second machine that shows the first one's original, and
//! servers that address devices by list position.

use super::*;

const NAME_A: &str = "127.0.0.1";
const NAME_B: &str = "my-pc.lan";

fn original() -> (String, Vec<Color>) {
    ("Rainbow".to_owned(), vec![ORIGINAL; 3])
}

/// A session under `host` that ends in a failed frame, so its lighting becomes a pending stash.
async fn failed_session(tx: &mpsc::UnboundedSender<Command>, world: &Mutex<World>, host: &str) {
    assert!(tx.send(connect_to(host)).is_ok());
    ms(500).await;
    apply(tx, 200);
    ms(100).await;
    assert_eq!(shows(world).0, "Direct");
    lock(world).fail_set_leds = 1;
    apply(tx, 100);
    ms(100).await;
}

/// Q1: one keyboard under two names. The first name's session failed (stash S1 = the real
/// original). The session under the second name saves the app's own frame as its "original".
/// Quit while that second session is live: which one wins?
#[tokio::test(start_paused = true)]
async fn q1_second_name_live_at_quit() {
    let world = World::new();
    let tx = start(&world);
    failed_session(&tx, &world, NAME_A).await;
    assert!(tx.send(connect_to(NAME_B)).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&world), original());
}

/// Q2: as Q1, but the second name's session fails too (stash S2 = an app frame), and the user
/// goes back to the first name, which adopts S1. A normal quit then restores the original over
/// the live connection; S2 is still pending and must not be written over it.
#[tokio::test(start_paused = true)]
async fn q2_back_to_the_first_name_then_quit() {
    let world = World::new();
    let tx = start(&world);
    failed_session(&tx, &world, NAME_A).await;
    failed_session(&tx, &world, NAME_B).await;
    assert!(tx.send(connect_to(NAME_A)).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(
        shows(&world),
        original(),
        "the app's frame replaced the original"
    );
}

/// Q2b: the same with lighting switched off (Disconnect) instead of a quit.
#[tokio::test(start_paused = true)]
async fn q2b_back_to_the_first_name_then_disconnect() {
    let world = World::new();
    let tx = start(&world);
    failed_session(&tx, &world, NAME_A).await;
    failed_session(&tx, &world, NAME_B).await;
    assert!(tx.send(connect_to(NAME_A)).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(500).await;
    assert_eq!(
        shows(&world),
        original(),
        "the app's frame replaced the original"
    );
    ms(60_000).await;
    assert_eq!(shows(&world), original());
}

/// Q3: as Q2, but the third session (first name again) fails as well, so the real original is
/// re-stashed *behind* the app-frame stash. Both are pending at quit.
#[tokio::test(start_paused = true)]
async fn q3_original_restashed_behind_the_app_frame_stash() {
    for delay_first in [false, true] {
        let world = World::new();
        let tx = start(&world);
        failed_session(&tx, &world, NAME_A).await;
        failed_session(&tx, &world, NAME_B).await;
        failed_session(&tx, &world, NAME_A).await;
        if delay_first {
            lock(&world).fail_connect = 1; // the first restore attempt of one stash fails
        }
        quit(&tx).await;
        assert_eq!(
            shows(&world),
            original(),
            "first_connect_fails={delay_first}"
        );
    }
}

/// Q4: one keyboard under two names whose own lighting is dim, in the live mode (Direct): it
/// is within the tolerance of the app's idle frame. Both sessions failed; both stashes pending.
#[tokio::test(start_paused = true)]
async fn q4_dim_direct_original_under_two_names() {
    let world = World::new();
    lock(&world).state.active = "Direct".to_owned();
    let own = shows(&world);
    let tx = start(&world);
    for host in [NAME_A, NAME_B] {
        assert!(tx.send(connect_to(host)).is_ok());
        ms(500).await;
        apply(&tx, 3); // the idle frame
        ms(100).await;
        apply(&tx, 200);
        ms(100).await;
        lock(&world).fail_set_leds = 1;
        apply(&tx, 100);
        ms(100).await;
    }
    quit(&tx).await;
    assert_eq!(shows(&world), own, "the app's frame replaced the original");
}

/// Q5: two machines, same keyboard, same node, both stashes pending. Machine B's `OpenRGB`
/// restarted and shows what happens to be A's original (the same startup profile), while B's own
/// original was something the user had set by hand. Seen on a fresh connection that is no
/// evidence of anything (the module's own rule): B's stash must be restored, not dropped.
#[tokio::test(start_paused = true)]
async fn q5_second_machine_shows_the_first_ones_original() {
    let (a, b) = (World::new(), World::new());
    {
        let mut w = lock(&b);
        w.state.modes.push(mode("Static", true, false));
        w.state.active = "Static".to_owned();
        w.state.colors = vec![Color::new(250, 0, 250); 3];
    }
    let b_own = shows(&b);
    let hosts = Hosts(vec![
        ("pc-a".to_owned(), Arc::clone(&a)),
        ("pc-b".to_owned(), Arc::clone(&b)),
    ]);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(hosts, rx, |_: Report| {}));
    for (name, w) in [("pc-a", &a), ("pc-b", &b)] {
        assert!(tx.send(connect_to(name)).is_ok());
        ms(500).await;
        apply(&tx, 200);
        ms(100).await;
        let mut w = lock(w);
        w.fail_set_leds = 1;
        w.fail_connect = 1_000_000;
    }
    apply(&tx, 100);
    ms(100).await;
    {
        lock(&a).fail_connect = 0;
        // B's server restarted into its startup profile: the same one as A's.
        let mut w = lock(&b);
        w.fail_connect = 0;
        w.state.active = "Rainbow".to_owned();
        w.state.colors = vec![ORIGINAL; 3];
    }
    quit(&tx).await;
    assert_eq!(shows(&a), original());
    assert_eq!(shows(&b), b_own, "B's stash was dropped unrestored");
}

/// Q6 (index-addressed server, SDK protocol 5 and older): after a rescan moved another device
/// to the keyboard's index, the session's colour frames go out unchecked. The other device must
/// not be painted (the app holds no stash to put its lighting back).
#[tokio::test(start_paused = true)]
async fn q6_frames_after_a_rescan_reach_another_device() {
    let (kbd, mouse) = (World::new(), World::new());
    {
        let mut w = lock(&mouse);
        w.ident.name = "Mouse".to_owned();
        w.ident.location = "HID: /dev/hidraw9".to_owned();
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(50, 50, 50); 3];
    }
    let mouse_before = shows(&mouse);
    let list: Listed = Arc::new(Mutex::new(vec![Arc::clone(&kbd)]));
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(ByIndex(Arc::clone(&list)), rx, |_: Report| {}));
    assert!(tx.send(connect_to("127.0.0.1")).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    list.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(0, Arc::clone(&mouse));
    let mut painted = 0;
    for c in 0..50u8 {
        apply(&tx, 100 + c);
        ms(100).await;
        if shows(&mouse) != mouse_before {
            painted += 1;
        }
    }
    assert_eq!(painted, 0, "frames that painted the mouse");
    quit(&tx).await;
    assert_eq!(
        shows(&kbd),
        original(),
        "the keyboard did not get its own back"
    );
    assert_eq!(
        shows(&mouse),
        mouse_before,
        "the mouse keeps the app's frame"
    );
}

/// Q7 (index-addressed server): the keyboard is re-plugged mid-session and a rescan lists it
/// at the same index under its new location: a legitimate change of identity. The quit must
/// still restore it, within the budget.
#[tokio::test(start_paused = true)]
async fn q7_replug_at_the_same_index() {
    let kbd = World::new();
    let list: Listed = Arc::new(Mutex::new(vec![Arc::clone(&kbd)]));
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(ByIndex(Arc::clone(&list)), rx, |_: Report| {}));
    assert!(tx.send(connect_to("127.0.0.1")).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    lock(&kbd).ident.location = "HID: /dev/hidraw4".to_owned();
    apply(&tx, 150);
    ms(100).await;
    let took = quit(&tx).await;
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
    assert_eq!(shows(&kbd), original());
}

/// Q8 (index-addressed server): the device's reported name differs between the list and every
/// later read for good (a server that names it differently per request). How does the worker
/// behave: does it loop, and is anything changed on the device?
#[tokio::test(start_paused = true)]
async fn q8_identity_never_matches() {
    let kbd = World::new();
    let list: Listed = Arc::new(Mutex::new(vec![Arc::clone(&kbd)]));
    let flip = Flip(ByIndex(Arc::clone(&list)), Arc::clone(&kbd));
    let (tx, rx) = mpsc::unbounded_channel();
    let statuses: Arc<Mutex<Vec<DeviceStatus>>> = Arc::default();
    let seen = Arc::clone(&statuses);
    tokio::spawn(run(flip, rx, move |r: Report| {
        if let Report::Status(s) = r {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(s);
        }
    }));
    assert!(tx.send(connect_to("127.0.0.1")).is_ok());
    ms(120_000).await;
    // It keeps trying, but with the reconnect backoff (1, 2, 4, 8, 16, then every 30 s).
    let attempts = statuses
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|s| matches!(s, DeviceStatus::Connecting))
        .count();
    assert!(attempts <= 9, "{attempts} attempts in two minutes");
    quit(&tx).await;
    assert_eq!(shows(&kbd), original(), "the device was changed");
}

/// A connector whose device answers under another location right after it was listed.
struct Flip(ByIndex, Arc<Mutex<World>>);

impl Connector for Flip {
    type Link = IndexLink;

    async fn connect(&self, target: &Target, exact: Option<&Known>) -> Result<(IndexLink, Names)> {
        tokio::task::yield_now().await; // a round trip
        lock(&self.1).ident.location = "listed".to_owned();
        let got = self.0.connect(target, exact).await;
        lock(&self.1).ident.location = "read".to_owned();
        got
    }
}
