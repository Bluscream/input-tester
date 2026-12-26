//! The round-12 audit probes, kept as regression tests: another machine's keyboard, one device
//! under two host names, and servers that address devices by their place in the list.

use super::stash::already_restored;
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

fn connect_to(host: &str) -> Command {
    Command::Connect {
        host: host.to_owned(),
        port: 6742,
        device: None,
    }
}

/// One fake keyboard per host name: a connector that, unlike `Fake`, looks at the host.
struct Hosts(Vec<(String, Arc<Mutex<World>>)>);

impl Connector for Hosts {
    type Link = FakeLink;

    async fn connect(&self, target: &Target, exact: Option<&Known>) -> Result<(FakeLink, Names)> {
        tokio::task::yield_now().await; // a round trip
        let world = self
            .0
            .iter()
            .find(|(host, _)| *host == target.0)
            .map(|(_, w)| Arc::clone(w))
            .ok_or_else(|| anyhow!("no such host"))?;
        let idents = vec![lock(&world).ident.clone()];
        let index = match exact {
            Some(want) => want
                .find(&idents)
                .ok_or_else(|| anyhow!("no such device"))?,
            None => 0,
        };
        let known = Known::at(&idents, index).ok_or_else(|| anyhow!("no such device"))?;
        let fail = {
            let mut w = lock(&world);
            w.connects.push(tokio::time::Instant::now());
            let fail = w.fail_connect > 0;
            w.fail_connect = w.fail_connect.saturating_sub(1);
            fail
        };
        if fail {
            return Err(Unreachable("connection refused".to_owned()).into());
        }
        Ok((FakeLink(world, known), Vec::new()))
    }
}

/// P1: two machines with the same keyboard model on the same hidraw node. Machine A's keyboard
/// has a pending stash (A went offline). The user points the app at machine B, whose keyboard
/// is in its Direct mode with the LEDs dark: within the tolerance of the app's idle frame
/// (3,3,3 by default). B must keep its own lighting; A's stash must not be written to B.
#[tokio::test(start_paused = true)]
async fn p1_another_machines_keyboard_does_not_get_the_stash() {
    let (a, b) = (World::new(), World::new());
    {
        let mut w = lock(&b);
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(10, 0, 0); 3];
    }
    let b_before = shows(&b);
    let hosts = Hosts(vec![
        ("pc-a".to_owned(), Arc::clone(&a)),
        ("pc-b".to_owned(), Arc::clone(&b)),
    ]);
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(hosts, rx, |_: Report| {}));
    assert!(tx.send(connect_to("pc-a")).is_ok());
    ms(100).await;
    apply(&tx, 3); // the idle frame
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        // Machine A goes away.
        let mut w = lock(&a);
        w.fail_set_leds = 1;
        w.fail_connect = 1_000_000;
    }
    apply(&tx, 100);
    ms(100).await;
    assert!(tx.send(connect_to("pc-b")).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    quit(&tx).await;
    assert_eq!(shows(&b), b_before, "B got another machine's lighting");
}

/// Two or more machines with the same keyboard on the same node, each with a pending stash:
/// every one gets its own lighting back, also when others are stuck in a write (they take turns,
/// since they might be one device).
#[tokio::test(start_paused = true)]
async fn same_keyboards_on_several_machines_all_get_their_own_back() {
    for stuck in 0..=4usize {
        let worlds: Vec<_> = (0..5).map(|_| World::new()).collect();
        let names = ["pc-a", "pc-b", "pc-c", "pc-d", "pc-e"];
        let mut before = Vec::new();
        for (i, w) in (0u8..).zip(&worlds) {
            lock(w).state.colors = vec![Color::new(10, 50 * i, 0); 3];
            before.push(shows(w));
        }
        let hosts = names.iter().map(|n| (*n).to_owned());
        let hosts = Hosts(hosts.zip(worlds.iter().map(Arc::clone)).collect());
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(hosts, rx, |_: Report| {}));
        for (name, w) in names.iter().zip(&worlds) {
            assert!(tx.send(connect_to(name)).is_ok());
            ms(500).await;
            apply(&tx, 200);
            ms(100).await;
            assert_eq!(shows(w).0, "Direct");
            let mut w = lock(w);
            w.fail_set_leds = 1;
            w.fail_connect = 1_000_000;
        }
        for (i, w) in worlds.iter().enumerate() {
            let mut w = lock(w);
            w.fail_connect = 0;
            w.set_leds_delay = Duration::from_millis(50);
            w.hang_set_leds = if i >= worlds.len() - stuck { 1_000 } else { 0 };
        }
        let took = quit(&tx).await;
        assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
        for (w, own) in worlds.iter().zip(&before).take(worlds.len() - stuck) {
            assert_eq!(shows(w), *own, "{stuck} stuck");
        }
    }
}

/// P2: one keyboard reached under 127.0.0.1 and then under a host name. Both spellings end up
/// with a stash of it; at quit both are restored at once. The result must be the original, and
/// (the rule in `write_back`) no colours may be written while the device is in an effect mode.
#[tokio::test(start_paused = true)]
async fn p2_two_stashes_of_one_device_under_two_host_names() {
    let world = World::new();
    {
        // The original is an effect without per-LED colours (the fake's "Rainbow" has them).
        let mut w = lock(&world);
        w.state.modes.push(mode("Wave", false, false));
        w.state.active = "Wave".to_owned();
    }
    let tx = start(&world);
    assert!(tx.send(connect_to("127.0.0.1")).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    lock(&world).fail_set_leds = 1;
    apply(&tx, 100); // stash under 127.0.0.1
    ms(100).await;
    assert!(tx.send(connect_to("my-pc.lan")).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    assert_eq!(shows(&world).0, "Direct");
    lock(&world).fail_set_leds = 1;
    apply(&tx, 120); // a second stash, under my-pc.lan
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_connect = 1; // the two restores get out of step
        w.set_leds_delay = Duration::from_millis(300);
        w.effect_writes = 0;
        w.connects.clear();
    }
    quit(&tx).await;
    let effect_writes = lock(&world).effect_writes;
    assert_eq!(shows(&world), ("Wave".to_owned(), vec![ORIGINAL; 3]));
    assert_eq!(effect_writes, 0, "colours written while in the effect mode");
}

/// A server that addresses devices by their place in its list (SDK protocol 5 and older; with
/// `openrgb2` the controller's id is that index). A rescan can put another device there.
type Listed = Arc<Mutex<Vec<Arc<Mutex<World>>>>>;
struct ByIndex(Listed);
struct IndexLink(Listed, usize, Known);

impl IndexLink {
    fn world(&self) -> Result<Arc<Mutex<World>>> {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.get(self.1)
            .cloned()
            .ok_or_else(|| anyhow!("no device at this index"))
    }
}

impl Link for IndexLink {
    fn name(&self) -> String {
        self.2.ident.name.clone()
    }

    fn known(&self) -> &Known {
        &self.2
    }

    fn answered_as(&self) -> DeviceIdent {
        self.world().map_or_else(
            |_| DeviceIdent::default(),
            |world| lock(&world).ident.clone(),
        )
    }

    fn is_by_index(&self) -> bool {
        true
    }

    fn led_names(&self) -> Vec<String> {
        vec!["A".into(), "B".into(), "C".into()]
    }

    async fn read_state(&mut self) -> Result<DeviceState> {
        tokio::task::yield_now().await; // a round trip
        let world = self.world()?;
        let state = lock(&world).state.clone();
        Ok(state)
    }

    async fn set_mode(&mut self, mode: &str, _max_brightness: bool) -> Result<()> {
        tokio::task::yield_now().await; // a round trip
        let world = self.world()?;
        mode.clone_into(&mut lock(&world).state.active);
        Ok(())
    }

    async fn set_leds(&mut self, colors: Vec<Color>) -> Result<()> {
        tokio::task::yield_now().await; // a round trip
        let world = self.world()?;
        lock(&world).state.colors = colors;
        Ok(())
    }
}

impl Connector for ByIndex {
    type Link = IndexLink;

    async fn connect(&self, _target: &Target, exact: Option<&Known>) -> Result<(IndexLink, Names)> {
        tokio::task::yield_now().await; // a round trip
        let idents: Vec<DeviceIdent> = {
            let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            list.iter().map(|w| lock(w).ident.clone()).collect()
        };
        let picked = match exact {
            Some(want) => want.find(&idents),
            None => idents.iter().position(|d| d.name.contains("Keyboard")),
        };
        let index = picked.ok_or_else(|| anyhow!("no such device"))?;
        let known = Known::at(&idents, index).ok_or_else(|| anyhow!("no such device"))?;
        Ok((IndexLink(Arc::clone(&self.0), index, known), Vec::new()))
    }
}

/// P3 (a model of an index-addressed server): during a session a rescan puts another device at
/// the keyboard's index. The quit must not write the keyboard's lighting to that device, and
/// the keyboard must get its own back.
#[tokio::test(start_paused = true)]
async fn p3_a_rescan_that_moves_the_keyboards_index() {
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
    assert_eq!(shows(&kbd).0, "Direct");
    // A rescan lists a newly found device ahead of the keyboard.
    list.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(0, Arc::clone(&mouse));
    quit(&tx).await;
    assert_eq!(
        shows(&mouse),
        mouse_before,
        "the mouse got the keyboard's lighting"
    );
    assert_eq!(shows(&kbd), original_state());
}

/// P4: the quit arrives while the automatic reconnect is in the middle of taking the device
/// over again (its mode switch never answers) and the device's stash is still pending.
async fn end_during_retake(replugged: bool, live_restore_fails: bool) {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.hang_set_mode = 1;
        if replugged {
            w.ident.location = "HID: /dev/hidraw4".to_owned();
            w.state.active = "Direct".to_owned();
            w.state.colors = vec![Color::new(9, 9, 9); 3];
        }
    }
    apply(&tx, 100); // stash; the reconnect follows after 1 s and hangs in its take-over
    ms(1200).await;
    if live_restore_fails {
        lock(&world).fail_set_leds = 1;
    }
    let took = quit(&tx).await;
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
    assert_eq!(shows(&world), original_state());
}

#[tokio::test(start_paused = true)]
async fn p4_end_during_the_retake_of_a_stashed_device() {
    end_during_retake(false, false).await;
    end_during_retake(false, true).await;
    end_during_retake(true, false).await;
    end_during_retake(true, true).await;
}

/// P5: how long a quit takes when a stashed keyboard is gone for good (unplugged) while the
/// server answers at once. Informational: the budget is 5 s.
#[tokio::test(start_paused = true)]
async fn p5_quit_with_an_unplugged_stashed_keyboard() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_cmd()).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.ident.name = "unplugged".to_owned();
        w.connects.clear();
    }
    apply(&tx, 100);
    ms(100).await;
    let took = quit(&tx).await;
    assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
}

/// P6: a device that reports no LEDs on the fresh connection (still being set up after a
/// restart) in its original mode counts as "already shows its own lighting".
#[test]
fn p6_no_leds_now_counts_as_restored() {
    let saved = Saved {
        colors: vec![ORIGINAL; 3],
        mode: "Static".to_owned(),
    };
    let mut trace = Trace::new("Direct".to_owned(), "Direct".to_owned());
    trace.wrote(&[APP; 3]);
    let now = DeviceState {
        modes: vec![mode("Direct", true, false), mode("Static", true, false)],
        active: "Static".to_owned(),
        colors: Vec::new(),
    };
    let dropped = already_restored(&saved, &trace, &now);
    assert!(
        !dropped,
        "nothing was restored, yet the stash would be dropped"
    );
}

/// P7: the same keyboard, re-plugged to a new node, reached under a non-loopback name of this
/// machine while its stash is pending under 127.0.0.1. After the re-plug it shows its hardware
/// default, not the app's frame, so the alias rule does not adopt. The quit must still end with
/// the original on it.
#[tokio::test(start_paused = true)]
async fn p7_replug_and_another_host_name() {
    let world = World::new();
    let tx = start(&world);
    assert!(tx.send(connect_to("127.0.0.1")).is_ok());
    ms(100).await;
    apply(&tx, 200);
    ms(100).await;
    {
        let mut w = lock(&world);
        w.fail_set_leds = 1;
        w.ident.location = "HID: /dev/hidraw4".to_owned();
        w.state.active = "Direct".to_owned();
        w.state.colors = vec![Color::new(90, 90, 90); 3];
    }
    apply(&tx, 100);
    ms(100).await;
    assert!(tx.send(connect_to("my-pc.lan")).is_ok());
    ms(500).await;
    apply(&tx, 150);
    ms(100).await;
    let during = shows(&world);
    quit(&tx).await;
    assert_eq!(during.0, "Direct", "the session was disturbed");
    assert_eq!(shows(&world), original_state());
}

#[path = "lighting_tests_audit13.rs"]
mod audit13;
