//! The round-14 audit probes, kept as regression tests: latency at the end, three host names, a
//! user's own change between sessions, twins, an End during a take-over, a re-plug to another
//! node, and host names that return late in a quit.

use std::sync::atomic::{AtomicU8, Ordering};

use super::*;

const A: &str = "127.0.0.1";
const B: &str = "my-pc.lan";
const C: &str = "192.168.2.50";

const UP: u8 = 0;
const REFUSES: u8 = 1;

type Devices = Arc<Mutex<Vec<Arc<Mutex<World>>>>>;

/// One host name: the devices its server lists, and whether it answers.
struct Name {
    host: &'static str,
    devices: Devices,
    state: Arc<AtomicU8>,
}

struct Net(Vec<Name>);

impl Connector for Net {
    type Link = FakeLink;

    async fn connect(&self, target: &Target, exact: Option<&Known>) -> Result<(FakeLink, Names)> {
        let name = self
            .0
            .iter()
            .find(|n| n.host == target.0)
            .ok_or_else(|| anyhow!("no such host"))?;
        if name.state.load(Ordering::SeqCst) == REFUSES {
            return Err(Unreachable("connection refused".to_owned()).into());
        }
        let list = name
            .devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Fake(list).connect(target, exact).await
    }
}

fn kbd(dim: bool, own: Color) -> Arc<Mutex<World>> {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.state.modes.push(mode("Wave", false, false));
        w.state.active = if dim { "Direct" } else { "Wave" }.to_owned();
        w.state.colors = vec![own; 3];
    }
    world
}

fn devices(list: &[&Arc<Mutex<World>>]) -> Devices {
    Arc::new(Mutex::new(list.iter().map(|w| Arc::clone(w)).collect()))
}

/// The same devices behind each of `hosts`; returns the switch of every name.
fn net(hosts: &[(&'static str, &Devices)]) -> (Net, Vec<Arc<AtomicU8>>) {
    let mut names = Vec::new();
    let mut states = Vec::new();
    for (host, devices) in hosts {
        let state = Arc::new(AtomicU8::new(UP));
        states.push(Arc::clone(&state));
        names.push(Name {
            host,
            devices: Arc::clone(devices),
            state,
        });
    }
    (Net(names), states)
}

fn spawn_net(net: Net) -> mpsc::UnboundedSender<Command> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(net, rx, |_: Report| {}));
    tx
}

fn connect_to(host: &str) -> Command {
    Command::Connect {
        host: host.to_owned(),
        port: 6742,
        device: None,
    }
}

fn apply(tx: &mpsc::UnboundedSender<Command>, c: u8) {
    assert!(tx.send(Command::Apply(vec![Rgb::new(c, c, c); 3])).is_ok());
}

async fn ms(n: u64) {
    tokio::time::sleep(Duration::from_millis(n)).await;
}

/// A session under `host` driving `world`; with `fails` its last frame fails (lighting stashed).
async fn session(
    tx: &mpsc::UnboundedSender<Command>,
    world: &Mutex<World>,
    host: &str,
    fails: bool,
) -> Result<(), String> {
    assert!(tx.send(connect_to(host)).is_ok());
    ms(500).await;
    apply(tx, 3);
    ms(50).await;
    apply(tx, 200);
    ms(50).await;
    let driven = ("Direct".to_owned(), vec![Color::new(200, 200, 200); 3]);
    if shows(world) != driven {
        return Err(format!("session disturbed: {:?}", shows(world)));
    }
    if fails {
        lock(world).fail_set_leds = 1;
        apply(tx, 100);
        ms(50).await;
    }
    Ok(())
}

async fn finish(tx: &mpsc::UnboundedSender<Command>, by_quit: bool) -> Result<(), String> {
    if by_quit {
        let took = quit(tx).await;
        if took > END_BUDGET + Duration::from_millis(20) {
            return Err(format!("the quit took {took:?}"));
        }
        ms(2000).await;
    } else {
        assert!(tx.send(Command::Disconnect).is_ok());
        ms(90_000).await;
    }
    Ok(())
}

fn verify(world: &Mutex<World>, own: &(String, Vec<Color>)) -> Result<(), String> {
    if shows(world) != *own {
        return Err(format!("device shows {:?}", shows(world)));
    }
    if lock(world).effect_writes > 0 {
        return Err("colours written in an effect mode".to_owned());
    }
    Ok(())
}

/// Every sequence of one to `max` sessions over `hosts` host names.
fn sequences(hosts: usize, max: usize) -> Vec<Vec<(usize, bool)>> {
    let mut all: Vec<Vec<(usize, bool)>> = vec![Vec::new()];
    let mut out = Vec::new();
    for _ in 0..max {
        let mut next = Vec::new();
        for s in &all {
            for host in 0..hosts {
                for fails in [false, true] {
                    let mut s = s.clone();
                    s.push((host, fails));
                    next.push(s);
                }
            }
        }
        out.extend(next.iter().cloned());
        all = next;
    }
    out
}

/// Fails with the first few broken cases, if there are any.
fn report(what: &str, cases: usize, broken: &[String]) {
    assert!(cases > 0, "{what}");
    let first = &broken[..broken.len().min(6)];
    assert!(
        broken.is_empty(),
        "{what}: {} of {cases} cases broken:\n{}",
        broken.len(),
        first.join("\n")
    );
}

// ---- R1: latency at the end -------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Slow {
    Leds,
    Mode,
    Connect,
    All,
}

async fn r1_case(
    sessions: &[(usize, bool)],
    dim: bool,
    slow: Slow,
    latency: u64,
    by_quit: bool,
) -> Result<(), String> {
    let world = kbd(dim, Color::new(12, 12, 12));
    let own = shows(&world);
    let list = devices(&[&world]);
    let (net, _) = net(&[(A, &list), (B, &list)]);
    let tx = spawn_net(net);
    for (host, fails) in sessions {
        session(&tx, &world, [A, B][*host], *fails).await?;
    }
    {
        let d = Duration::from_millis(latency);
        let mut w = lock(&world);
        if matches!(slow, Slow::Leds | Slow::All) {
            w.set_leds_delay = d;
        }
        if matches!(slow, Slow::Mode | Slow::All) {
            w.set_mode_delay = d;
        }
        if matches!(slow, Slow::Connect | Slow::All) {
            w.connect_delay = d;
        }
    }
    finish(&tx, by_quit).await?;
    verify(&world, &own)
}

/// One machine, two names, every sequence of up to three sessions, and a server that answers
/// slowly from the end of the last session on. (At 600 ms per connect, mode switch and colour
/// write together, a few quits run out of time.)
#[tokio::test(start_paused = true)]
async fn r1_latency_at_the_end() {
    for by_quit in [true, false] {
        for slow in [Slow::Leds, Slow::Mode, Slow::Connect, Slow::All] {
            for latency in [50, 100, 150, 200, 250, 300, 400] {
                let (mut cases, mut broken) = (0, Vec::new());
                for sessions in sequences(2, 3) {
                    for dim in [false, true] {
                        cases += 1;
                        if let Err(e) = r1_case(&sessions, dim, slow, latency, by_quit).await {
                            broken.push(format!("{sessions:?} dim={dim}: {e}"));
                        }
                    }
                }
                report(
                    &format!("R1 quit={by_quit} {slow:?} {latency} ms"),
                    cases,
                    &broken,
                );
            }
        }
    }
}

// ---- R2: three host names for one machine -----------------------------------------------------

#[tokio::test(start_paused = true)]
async fn r2_three_names_one_machine() {
    let (mut cases, mut broken) = (0, Vec::new());
    for sessions in sequences(3, 3) {
        for bits in 0..12u8 {
            let (dim, by_quit, fault) = (bits & 1 != 0, bits & 2 != 0, bits >> 2);
            let world = kbd(dim, Color::new(12, 12, 12));
            let own = shows(&world);
            let list = devices(&[&world]);
            let (net, _) = net(&[(A, &list), (B, &list), (C, &list)]);
            let tx = spawn_net(net);
            cases += 1;
            let mut result = Ok(());
            for (host, fails) in &sessions {
                result = session(&tx, &world, [A, B, C][*host], *fails).await;
                if result.is_err() {
                    break;
                }
            }
            if result.is_ok() {
                match fault {
                    1 => lock(&world).fail_connect = 1,
                    2 => lock(&world).fail_set_leds = 1,
                    _ => {}
                }
                result = finish(&tx, by_quit).await;
            }
            if let Err(e) = result.and_then(|()| verify(&world, &own)) {
                broken.push(format!(
                    "{sessions:?} dim={dim} quit={by_quit} fault={fault}: {e}"
                ));
            }
        }
    }
    report("R2 three names", cases, &broken);
}

// ---- R3: the user's own change after a restore that stays listed ------------------------------

/// Both names' sessions failed, the second name is dead, the first name's session then put the
/// original back (Disconnect). Rule 4 keeps that entry listed. Returns with the user having
/// picked "Rainbow" by hand afterwards.
async fn r3_setup(
    a: &Arc<Mutex<World>>,
    b: &Arc<Mutex<World>>,
) -> (mpsc::UnboundedSender<Command>, Vec<Arc<AtomicU8>>) {
    let (list_a, list_b) = (devices(&[a]), devices(&[b]));
    let (net, states) = net(&[(A, &list_a), (B, &list_b)]);
    let tx = spawn_net(net);
    assert_eq!(session(&tx, a, A, true).await, Ok(()));
    assert_eq!(session(&tx, b, B, true).await, Ok(()));
    states[1].store(REFUSES, Ordering::SeqCst);
    assert!(tx.send(connect_to(A)).is_ok());
    ms(500).await;
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(500).await;
    assert_eq!(shows(a), ("Wave".to_owned(), vec![ORIGINAL; 3]));
    "Rainbow".clone_into(&mut lock(a).state.active);
    (tx, states)
}

/// R3a, a known limit (`lighting_stash.rs`): one machine, and the dead name comes back while
/// lighting is off. The original wins over the user's later choice; the app's frame never does.
#[tokio::test(start_paused = true)]
async fn r3a_known_limit_dead_name_returns_while_lighting_is_off() {
    let world = kbd(false, ORIGINAL);
    let (tx, states) = r3_setup(&world, &world).await;
    ms(60_000).await;
    assert_eq!(
        shows(&world).0,
        "Rainbow",
        "left alone while the name is dead"
    );
    states[1].store(UP, Ordering::SeqCst);
    ms(120_000).await;
    drop(tx);
    assert_eq!(shows(&world), ("Wave".to_owned(), vec![ORIGINAL; 3]));
}

/// R3b, the same limit: the user connects through the returned name, then quits.
#[tokio::test(start_paused = true)]
async fn r3b_known_limit_reconnect_through_the_returned_name() {
    let world = kbd(false, ORIGINAL);
    let (tx, states) = r3_setup(&world, &world).await;
    states[1].store(UP, Ordering::SeqCst);
    assert!(tx.send(connect_to(B)).is_ok());
    ms(400).await;
    apply(&tx, 200);
    ms(50).await;
    quit(&tx).await;
    assert_eq!(shows(&world), ("Wave".to_owned(), vec![ORIGINAL; 3]));
}

/// R3c: one machine, the second name stays dead. Lighting on again under the first name, and
/// the take-over hiccups once (the mode switch fails, the worker reconnects after 1 s).
/// Without the hiccup this is `a_restored_lighting_waiting_for_a_dead_name_is_left_alone`.
#[tokio::test(start_paused = true)]
async fn r3c_take_over_fails_once_after_the_users_change() {
    let world = kbd(false, ORIGINAL);
    let (tx, _states) = r3_setup(&world, &world).await;
    lock(&world).fail_set_mode = 1;
    assert!(tx.send(connect_to(A)).is_ok());
    ms(1700).await;
    apply(&tx, 200);
    ms(50).await;
    assert_eq!(shows(&world).0, "Direct", "the session runs");
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Rainbow", "the user's later choice");
}

/// R3d, a known limit (`lighting_stash.rs`): two real machines with the same keyboard model.
/// Machine A's original was put back and the user changed A's lighting afterwards. When machine B
/// answers again, its restore makes the app write A's original once more. B gets its own back,
/// and neither ever ends on an app frame.
#[tokio::test(start_paused = true)]
async fn r3d_known_limit_restoring_machine_b_rewrites_machine_a() {
    let (a, b) = (kbd(false, ORIGINAL), kbd(false, Color::new(9, 0, 4)));
    let own_b = shows(&b);
    let (tx, states) = r3_setup(&a, &b).await;
    states[1].store(UP, Ordering::SeqCst);
    ms(120_000).await;
    drop(tx);
    assert_eq!(shows(&b), own_b, "machine B got its own back");
    assert_eq!(shows(&a), ("Wave".to_owned(), vec![ORIGINAL; 3]));
}

/// R3d, the same limit through a new session on machine B instead of a background retry.
#[tokio::test(start_paused = true)]
async fn r3d_known_limit_a_session_on_machine_b_rewrites_machine_a() {
    let (a, b) = (kbd(false, ORIGINAL), kbd(false, Color::new(9, 0, 4)));
    let own_b = shows(&b);
    let (tx, states) = r3_setup(&a, &b).await;
    states[1].store(UP, Ordering::SeqCst);
    assert!(tx.send(connect_to(B)).is_ok());
    ms(400).await;
    apply(&tx, 200);
    ms(50).await;
    quit(&tx).await;
    assert_eq!(shows(&b), own_b, "machine B got its own back");
    assert_eq!(shows(&a), ("Wave".to_owned(), vec![ORIGINAL; 3]));
}

/// Round 15, the shortest case an exception to rule 3 broke: one device, and the user's own
/// change is "Direct" with colours the app once wrote. When the dead name returns, the device
/// has to end on the original, not on the app's frame that is stashed under that name.
#[tokio::test(start_paused = true)]
async fn an_app_frame_picked_by_the_user_does_not_cost_the_original() {
    for (frame, how) in [3u8, 100]
        .into_iter()
        .flat_map(|frame| ["wait", "disconnect", "quit"].map(|how| (frame, how)))
    {
        let world = kbd(false, ORIGINAL);
        let (tx, states) = r3_setup(&world, &world).await;
        {
            let mut w = lock(&world);
            "Direct".clone_into(&mut w.state.active);
            w.state.colors = vec![Color::new(frame, frame, frame); 3];
        }
        states[1].store(UP, Ordering::SeqCst);
        match how {
            "wait" => ms(120_000).await,
            _ => assert_eq!(finish(&tx, how == "quit").await, Ok(())),
        }
        let own = ("Wave".to_owned(), vec![ORIGINAL; 3]);
        assert_eq!(shows(&world), own, "frame {frame}, {how}");
    }
}

// ---- R4: twins --------------------------------------------------------------------------------

fn twin(own: Color) -> Arc<Mutex<World>> {
    let w = kbd(false, own);
    {
        let mut t = lock(&w);
        t.ident.location = "HID: /dev/hidraw2".to_owned();
        t.rank = 1;
    }
    w
}

/// Two identical keyboards on one machine under two names; sessions on the first one failed
/// under both. Whatever happens to the first, nothing is written to its twin.
#[tokio::test(start_paused = true)]
async fn r4_twins_under_two_names() {
    for end in ["stays", "unplugged", "replugged", "twin replugged too"] {
        for by_quit in [true, false] {
            let (k1, k2) = (kbd(false, ORIGINAL), twin(Color::new(9, 0, 4)));
            let (own1, own2) = (shows(&k1), shows(&k2));
            let list = devices(&[&k1, &k2]);
            let (net, _) = net(&[(A, &list), (B, &list)]);
            let tx = spawn_net(net);
            assert_eq!(session(&tx, &k1, A, true).await, Ok(()));
            assert_eq!(session(&tx, &k1, B, true).await, Ok(()));
            match end {
                "unplugged" => {
                    let mut l = list.lock().unwrap_or_else(PoisonError::into_inner);
                    l.remove(0);
                }
                "replugged" => "HID: /dev/hidraw7".clone_into(&mut lock(&k1).ident.location),
                "twin replugged too" => {
                    "HID: /dev/hidraw7".clone_into(&mut lock(&k1).ident.location);
                    "HID: /dev/hidraw8".clone_into(&mut lock(&k2).ident.location);
                }
                _ => {}
            }
            let took = finish(&tx, by_quit).await;
            assert_eq!(took, Ok(()), "{end} quit={by_quit}");
            assert_eq!(
                shows(&k2),
                own2,
                "{end} quit={by_quit}: the twin was written to"
            );
            // Gone, or not to be told from its twin: left as it is.
            let restored = end == "stays" || end == "replugged";
            assert_eq!(shows(&k1) == own1, restored, "{end} quit={by_quit}");
        }
    }
}

// ---- R5: End during a take-over ---------------------------------------------------------------

/// After each prefix of failed sessions, a Connect is cut off by a quit at every 20 ms of a slow
/// connect and take-over.
#[tokio::test(start_paused = true)]
async fn r5_end_during_a_take_over() {
    let prefixes: [&[usize]; 4] = [&[0], &[0, 1], &[0, 1, 0], &[1, 0]];
    let (mut cases, mut broken) = (0, Vec::new());
    for prefix in prefixes {
        for next in [0usize, 1] {
            for dim in [false, true] {
                for at in (0..=700u64).step_by(20) {
                    let world = kbd(dim, Color::new(12, 12, 12));
                    let own = shows(&world);
                    let list = devices(&[&world]);
                    let (net, _) = net(&[(A, &list), (B, &list)]);
                    let tx = spawn_net(net);
                    cases += 1;
                    let mut result = Ok(());
                    for host in prefix {
                        result = result.and(session(&tx, &world, [A, B][*host], true).await);
                    }
                    {
                        let mut w = lock(&world);
                        w.connect_delay = Duration::from_millis(100);
                        w.set_mode_delay = Duration::from_millis(200);
                    }
                    assert!(tx.send(connect_to([A, B][next])).is_ok());
                    ms(at).await;
                    let result = match result {
                        Ok(()) => finish(&tx, true).await,
                        e => e,
                    };
                    if let Err(e) = result.and_then(|()| verify(&world, &own)) {
                        broken.push(format!("{prefix:?} then {next} dim={dim} at {at} ms: {e}"));
                    }
                }
            }
        }
    }
    report("R5 End during a take-over", cases, &broken);
}

// ---- R6: re-plug to another node --------------------------------------------------------------

/// One machine, two names; the keyboard moves to another node before session `at` (or before
/// the end).
#[tokio::test(start_paused = true)]
async fn r6_replug_to_another_node() {
    let (mut cases, mut broken) = (0, Vec::new());
    for sessions in sequences(2, 3) {
        for at in 1..=sessions.len() {
            for bits in 0..4u8 {
                let (dim, by_quit) = (bits & 1 != 0, bits & 2 != 0);
                let world = kbd(dim, Color::new(12, 12, 12));
                let own = shows(&world);
                let list = devices(&[&world]);
                let (net, _) = net(&[(A, &list), (B, &list)]);
                let tx = spawn_net(net);
                cases += 1;
                let mut result = Ok(());
                for (i, (host, fails)) in sessions.iter().enumerate() {
                    if i == at {
                        "HID: /dev/hidraw7".clone_into(&mut lock(&world).ident.location);
                    }
                    result = result.and(session(&tx, &world, [A, B][*host], *fails).await);
                }
                if at == sessions.len() {
                    "HID: /dev/hidraw7".clone_into(&mut lock(&world).ident.location);
                }
                let result = match result {
                    Ok(()) => finish(&tx, by_quit).await,
                    e => e,
                };
                if let Err(e) = result.and_then(|()| verify(&world, &own)) {
                    broken.push(format!(
                        "{sessions:?} replug before {at} dim={dim} quit={by_quit}: {e}"
                    ));
                }
            }
        }
    }
    report("R6 re-plug", cases, &broken);
}

// ---- R7: the 0.75 s reserve at quit -----------------------------------------------------------

/// One machine. The other name(s) refuse at the quit and come back `back` ms into it, with a
/// server that writes slowly. `live`: a session under the first name is running at the quit.
async fn r7_case(
    names: usize,
    dim: bool,
    live: bool,
    latency: u64,
    back: u64,
) -> Result<(), String> {
    let world = kbd(dim, Color::new(12, 12, 12));
    let own = shows(&world);
    let list = devices(&[&world]);
    let hosts = [(A, &list), (B, &list), (C, &list)];
    let (net, states) = net(&hosts[..names]);
    let tx = spawn_net(net);
    for host in &[A, B, C][..names] {
        session(&tx, &world, host, true).await?;
    }
    if live {
        session(&tx, &world, A, false).await?;
    }
    for s in &states[1..] {
        s.store(REFUSES, Ordering::SeqCst);
    }
    lock(&world).set_leds_delay = Duration::from_millis(latency);
    let later: Vec<_> = states[1..].iter().map(Arc::clone).collect();
    tokio::spawn(async move {
        ms(back).await;
        for s in later {
            s.store(UP, Ordering::SeqCst);
        }
    });
    finish(&tx, true).await?;
    verify(&world, &own)
}

#[tokio::test(start_paused = true)]
async fn r7_names_that_return_late_in_the_quit() {
    for names in [2usize, 3] {
        for live in [false, true] {
            for latency in [0u64, 100, 200, 300, 400] {
                let (mut cases, mut broken) = (0, Vec::new());
                for dim in [false, true] {
                    for back in (0..=4950u64).step_by(50) {
                        cases += 1;
                        if let Err(e) = r7_case(names, dim, live, latency, back).await {
                            broken.push(format!("dim={dim} back after {back} ms: {e}"));
                        }
                    }
                }
                report(
                    &format!("R7 names={names} live={live} set_leds {latency} ms"),
                    cases,
                    &broken,
                );
            }
        }
    }
}
