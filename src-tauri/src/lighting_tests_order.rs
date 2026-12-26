//! The order of restores (`lighting_stash.rs`, rules 1 to 6), checked over every combination of
//! up to three sessions (four without most faults), one or two machines behind two host names, kinds of original lighting,
//! faults while restoring, and quit or Disconnect.
//!
//! In every one: each reachable device ends on its own original, no colours are written in an
//! effect mode, and a quit stays within its budget.

use std::sync::atomic::{AtomicU8, Ordering};

use super::*;

const NAMES: [&str; 2] = ["127.0.0.1", "my-pc.lan"];

/// How a host name answers from the end of the last session on.
const UP: u8 = 0;
const REFUSES: u8 = 1;
const HANGS: u8 = 2;

/// Two host names, each leading to a machine with one keyboard (maybe the same machine).
struct Net {
    hosts: [Arc<Mutex<World>>; 2],
    /// [`UP`], [`REFUSES`] or [`HANGS`], for the second name.
    second: Arc<AtomicU8>,
}

impl Connector for Net {
    type Link = FakeLink;

    async fn connect(&self, target: &Target, exact: Option<&Known>) -> Result<(FakeLink, Names)> {
        let index = usize::from(target.0 == NAMES[1]);
        match self.second.load(Ordering::SeqCst) {
            REFUSES if index == 1 => {
                return Err(Unreachable("connection refused".to_owned()).into());
            }
            HANGS if index == 1 => std::future::pending::<()>().await,
            _ => {}
        }
        Fake(vec![Arc::clone(&self.hosts[index])])
            .connect(target, exact)
            .await
    }
}

/// What goes wrong when the last session ends, on each device.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fault {
    None,
    Connects(u32),
    /// The first colour write fails; with `true` the second.
    Leds(bool),
    Mode,
    LedsHang,
    Slow,
    /// The second host name refuses connections, or accepts and never answers.
    SecondName(u8),
}

const FAULTS: [Fault; 10] = [
    Fault::None,
    Fault::Connects(1),
    Fault::Connects(3),
    Fault::Leds(false),
    Fault::Leds(true),
    Fault::Mode,
    Fault::LedsHang,
    Fault::Slow,
    Fault::SecondName(REFUSES),
    Fault::SecondName(HANGS),
];

#[derive(Debug, Clone)]
struct Case {
    one_machine: bool,
    /// The sessions in order: which host name, and whether it fails (its lighting is stashed)
    /// or goes on until the next one or the end.
    sessions: Vec<(usize, bool)>,
    /// The original is a dim frame in the live mode, close to the app's idle frame; else an
    /// effect without per-LED colours.
    dim: bool,
    fault: Fault,
    quit: bool,
}

fn keyboard(dim: bool, own: Color) -> Arc<Mutex<World>> {
    let world = World::new();
    {
        let mut w = lock(&world);
        w.state.modes.push(mode("Wave", false, false));
        w.state.active = if dim { "Direct" } else { "Wave" }.to_owned();
        w.state.colors = vec![own; 3];
    }
    world
}

fn inject(fault: Fault, w: &mut World, second: &AtomicU8) {
    match fault {
        Fault::None => {}
        Fault::Connects(n) => w.fail_connect = n,
        Fault::Leds(later) => {
            w.pass_set_leds_first = u32::from(later);
            w.fail_set_leds = 1;
        }
        Fault::Mode => w.fail_set_mode = 1,
        Fault::LedsHang => w.hang_set_leds = 1,
        Fault::Slow => w.set_leds_delay = Duration::from_millis(150),
        Fault::SecondName(how) => second.store(how, Ordering::SeqCst),
    }
}

async fn ms(n: u64) {
    tokio::time::sleep(Duration::from_millis(n)).await;
}

fn apply(tx: &mpsc::UnboundedSender<Command>, c: u8) {
    assert!(tx.send(Command::Apply(vec![Rgb::new(c, c, c); 3])).is_ok());
}

/// Runs one case; what broke, if anything.
async fn check(case: &Case) -> Result<(), String> {
    let first = keyboard(case.dim, Color::new(12, 12, 12));
    let other = keyboard(case.dim, Color::new(9, 0, 4));
    let second = if case.one_machine { &first } else { &other };
    let hosts = [Arc::clone(&first), Arc::clone(second)];
    let own = [shows(&hosts[0]), shows(&hosts[1])];
    let name_state = Arc::new(AtomicU8::new(UP));
    let net = Net {
        hosts: hosts.clone(),
        second: Arc::clone(&name_state),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(net, rx, |_: Report| {}));
    for (host, fails) in &case.sessions {
        let connect = Command::Connect {
            host: NAMES[*host].to_owned(),
            port: 6742,
            device: None,
        };
        assert!(tx.send(connect).is_ok());
        ms(500).await;
        apply(&tx, 3); // the idle frame
        ms(50).await;
        apply(&tx, 200);
        ms(50).await;
        let driven = ("Direct".to_owned(), vec![Color::new(200, 200, 200); 3]);
        if shows(&hosts[*host]) != driven {
            return Err(format!("session disturbed: {:?}", shows(&hosts[*host])));
        }
        if *fails {
            lock(&hosts[*host]).fail_set_leds = 1;
            apply(&tx, 100);
            ms(50).await;
        }
    }
    let machines = if case.one_machine { 1 } else { 2 };
    for world in &hosts[..machines] {
        inject(case.fault, &mut lock(world), &name_state);
    }
    if case.quit {
        let took = quit(&tx).await;
        if took > END_BUDGET + Duration::from_millis(20) {
            return Err(format!("the quit took {took:?}"));
        }
    } else {
        assert!(tx.send(Command::Disconnect).is_ok());
        ms(90_000).await; // the background retries included
    }
    for (i, world) in hosts[..machines].iter().enumerate() {
        let gone = i == 1 && matches!(case.fault, Fault::SecondName(_));
        if !gone && shows(world) != own[i] {
            return Err(format!("device {i} shows {:?}", shows(world)));
        }
        if lock(world).effect_writes > 0 {
            return Err(format!("device {i}: colours written in an effect mode"));
        }
    }
    Ok(())
}

/// Every sequence of one to four sessions.
fn sequences() -> Vec<Vec<(usize, bool)>> {
    let mut all: Vec<Vec<(usize, bool)>> = vec![Vec::new()];
    let mut out = Vec::new();
    for _ in 0..4 {
        all = all
            .iter()
            .flat_map(|s| {
                [(0, false), (0, true), (1, false), (1, true)].map(|next| {
                    let mut s = s.clone();
                    s.push(next);
                    s
                })
            })
            .collect();
        out.extend(all.iter().cloned());
    }
    out
}

/// Whether the case can end well at all. On one machine whose second name is dead at the end,
/// an original taken under that name is out of reach: nothing tells that the first name leads
/// to the same device. So the oldest lighting still outstanding must be the first name's, or
/// be the live session's (its connection still works) with nothing else outstanding.
fn solvable(case: &Case) -> bool {
    if !case.one_machine || !matches!(case.fault, Fault::SecondName(_)) {
        return true;
    }
    let mut outstanding: Vec<usize> = Vec::new();
    let last = case.sessions.len() - 1;
    for (i, (host, fails)) in case.sessions.iter().enumerate() {
        if !outstanding.contains(host) {
            outstanding.push(*host);
        }
        // Put back when the next session starts; the oldest stays while others are pending.
        if !fails && i != last && (outstanding[0] != *host || outstanding.len() == 1) {
            outstanding.retain(|h| h != host);
        }
    }
    outstanding[0] == 0 || (outstanding == [1] && case.sessions[last] == (1, false))
}

#[tokio::test(start_paused = true)]
async fn every_device_ends_on_its_own_original() {
    let mut broken = Vec::new();
    let mut cases = 0;
    for sessions in sequences() {
        let faults = if sessions.len() > 3 {
            &FAULTS[..2]
        } else {
            &FAULTS[..]
        };
        for &fault in faults {
            for bits in 0..8u8 {
                let case = Case {
                    one_machine: bits & 1 == 0,
                    sessions: sessions.clone(),
                    dim: bits & 2 != 0,
                    fault,
                    quit: bits & 4 != 0,
                };
                if !solvable(&case) {
                    continue;
                }
                cases += 1;
                if let Err(e) = check(&case).await {
                    broken.push(format!("{case:?}: {e}"));
                }
            }
        }
    }
    assert!(cases > 4000, "{cases} cases");
    assert!(
        broken.is_empty(),
        "{} of {cases} cases:\n{}",
        broken.len(),
        broken[..broken.len().min(25)].join("\n")
    );
}

fn connect_to(host: usize) -> Command {
    Command::Connect {
        host: NAMES[host].to_owned(),
        port: 6742,
        device: None,
    }
}

/// The second name comes back late in the quit, when the original is long restored: whether its
/// app-frame stash still gets written or not, there is time to write the original after it.
#[tokio::test(start_paused = true)]
async fn a_name_that_returns_late_does_not_cost_the_original() {
    for back in (3000..=4900).step_by(100) {
        let world = keyboard(false, ORIGINAL);
        let second = Arc::new(AtomicU8::new(UP));
        let net = Net {
            hosts: [Arc::clone(&world), Arc::clone(&world)],
            second: Arc::clone(&second),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(net, rx, |_: Report| {}));
        for host in [0, 1] {
            assert!(tx.send(connect_to(host)).is_ok());
            ms(500).await;
            apply(&tx, 200);
            ms(50).await;
            lock(&world).fail_set_leds = 1;
            apply(&tx, 100);
            ms(50).await;
        }
        second.store(REFUSES, Ordering::SeqCst);
        lock(&world).set_leds_delay = Duration::from_millis(400);
        tokio::spawn(async move {
            ms(back).await;
            second.store(UP, Ordering::SeqCst);
        });
        let took = quit(&tx).await;
        assert!(took <= END_BUDGET + Duration::from_millis(20), "{took:?}");
        ms(1000).await;
        let own = ("Wave".to_owned(), vec![ORIGINAL; 3]);
        assert_eq!(shows(&world), own, "back after {back} ms");
    }
}

/// While the second name stays dead, the lighting restored under the first is remembered, but
/// not written again and again over what the user picks afterwards.
#[tokio::test(start_paused = true)]
async fn a_restored_lighting_waiting_for_a_dead_name_is_left_alone() {
    let world = keyboard(false, ORIGINAL);
    let second = Arc::new(AtomicU8::new(UP));
    let net = Net {
        hosts: [Arc::clone(&world), Arc::clone(&world)],
        second: Arc::clone(&second),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(net, rx, |_: Report| {}));
    for host in [0, 1] {
        assert!(tx.send(connect_to(host)).is_ok());
        ms(500).await;
        apply(&tx, 200);
        ms(50).await;
        lock(&world).fail_set_leds = 1;
        apply(&tx, 100);
        ms(50).await;
    }
    second.store(REFUSES, Ordering::SeqCst);
    assert!(tx.send(connect_to(0)).is_ok());
    ms(500).await;
    assert!(tx.send(Command::Disconnect).is_ok());
    ms(500).await;
    assert_eq!(shows(&world), ("Wave".to_owned(), vec![ORIGINAL; 3]));
    "Rainbow".clone_into(&mut lock(&world).state.active);
    ms(120_000).await;
    assert_eq!(shows(&world).0, "Rainbow", "the user's later choice stays");
    // Lighting on again under the first name: that choice is what a quit restores.
    assert!(tx.send(connect_to(0)).is_ok());
    ms(500).await;
    apply(&tx, 200);
    ms(50).await;
    quit(&tx).await;
    assert_eq!(shows(&world).0, "Rainbow");
}
