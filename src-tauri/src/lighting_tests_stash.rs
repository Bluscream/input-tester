//! Tests of the stash rules: which controller a pending stash belongs to, and when it counts as
//! restored.

use super::stash::{Adopted, Phase};
use super::*;

fn server(host: &str) -> Server {
    (host.to_owned(), 6742)
}

fn known(ident: &DeviceIdent, others: &[&DeviceIdent]) -> Known {
    Known {
        ident: ident.clone(),
        others: others.iter().map(|d| (*d).clone()).collect(),
    }
}

fn with_serial(serial: &str, d: DeviceIdent) -> DeviceIdent {
    DeviceIdent {
        serial: serial.to_owned(),
        ..d
    }
}

fn kbd(node: u8) -> DeviceIdent {
    ident("Keyboard", &format!("HID: /dev/hidraw{node}"))
}

fn modes_pending(stashes: &Stashes) -> Vec<String> {
    let ids = stashes.ids();
    let pending = ids.iter().filter_map(|id| stashes.get(*id));
    pending.map(|s| s.saved.mode.clone()).collect()
}

#[test]
fn loopback_spellings_are_one_server() {
    let local = server("127.0.0.1");
    for host in ["127.0.0.1", "localhost", "LOCALHOST", "::1", "[::1]"] {
        assert!(same_server(&local, &server(host)), "{host}");
    }
    assert!(!same_server(&local, &server("192.168.2.11")));
    assert!(!same_server(&local, &("localhost".to_owned(), 6743)));
    assert!(same_server(&server("Nas"), &server("nas")));
}

fn add(stashes: &mut Stashes, stash: Stash) -> StashId {
    let id = stashes.new_id();
    stashes.put(id, stash)
}

fn adopt(stashes: &mut Stashes, server: &Server, device: &DeviceIdent, taken: Saved) -> Adopted {
    let id = stashes.new_id();
    stashes.adopt(id, server, device, taken)
}

/// The same device as `stash_of("kbd", …)`, reached under another host name.
fn alias_of(mode: &str) -> Stash {
    Stash {
        server: server("pc.lan"),
        ..stash_of("kbd", mode)
    }
}

#[test]
fn a_controller_adopts_only_its_own_stash() {
    let mut stashes = Stashes::default();
    let own_id = add(&mut stashes, stash_of("kbd", "Rainbow"));
    add(&mut stashes, stash_of("mouse", "Breathing"));
    // Another controller (a different first keyboard after a restart) adopts nothing.
    let stranger = ident("Other Keyboard", "HID: /dev/hidraw7");
    let local = server("localhost");
    let got = adopt(&mut stashes, &local, &stranger, saved("Static"));
    assert_eq!((got.saved, got.trace), (saved("Static"), None));
    assert!(got.id > own_id);
    // The same controller adopts its own, with its age and the frames it may still show.
    let own = ident("kbd", "HID: /dev/hidraw1");
    let got = adopt(&mut stashes, &local, &own, saved("Direct"));
    assert_eq!((got.id, got.saved), (own_id, saved("Rainbow")));
    assert_eq!(got.trace, Some(trace()));
    assert_eq!(modes_pending(&stashes), ["Breathing"], "the other's stays");
}

#[test]
fn a_stash_is_not_adopted_under_another_host_name() {
    let mut stashes = Stashes::default();
    add(&mut stashes, stash_of("kbd", "Rainbow"));
    let (pc, own) = (server("pc.lan"), ident("kbd", "HID: /dev/hidraw1"));
    // Not even if it shows the app's frame: another machine's dark keyboard does as well.
    let app = Saved {
        colors: vec![APP],
        mode: "Direct".to_owned(),
    };
    for taken in [saved("Static"), app] {
        let got = adopt(&mut stashes, &pc, &own, taken.clone());
        assert_eq!((got.saved, got.trace), (taken, None));
    }
    assert_eq!(modes_pending(&stashes), ["Rainbow"]);
}

#[test]
fn a_restored_stash_stays_until_newer_related_ones_are_restored() {
    let mut stashes = Stashes::default();
    let older = add(&mut stashes, stash_of("kbd", "Rainbow"));
    let newer = add(&mut stashes, alias_of("Direct"));
    let other = add(&mut stashes, stash_of("mouse", "Static"));
    stashes.settle(older);
    assert_eq!(stashes.phase(older), Some(Phase::Settled));
    assert_eq!(stashes.due(), [newer, other]);
    // The newer one is written: the older has to be written again after it.
    let NewerAt(pc, kbd) = newer_at();
    stashes.disturb(
        newer,
        &pc,
        &kbd,
        &showing("Rainbow", &[Color::new(1, 2, 3)]),
    );
    assert_eq!(stashes.disturbed(), [older]);
    stashes.settle(newer);
    assert_eq!(
        stashes.ids(),
        [older, other],
        "nothing newer than the newer one"
    );
    stashes.begin(older);
    stashes.settle(older);
    assert_eq!(stashes.ids(), [other]);
}

struct NewerAt(Server, DeviceIdent);

fn newer_at() -> NewerAt {
    NewerAt(server("pc.lan"), ident("kbd", "HID: /dev/hidraw1"))
}

#[test]
fn writing_an_older_stash_does_not_disturb_a_newer_one() {
    let mut stashes = Stashes::default();
    let older = add(&mut stashes, stash_of("kbd", "Rainbow"));
    let middle = add(&mut stashes, alias_of("Direct"));
    let newest = add(
        &mut stashes,
        Stash {
            server: server("pc2.lan"),
            ..stash_of("kbd", "Direct")
        },
    );
    stashes.settle(middle);
    let first = stash_of("kbd", "x");
    let now = showing("Rainbow", &[Color::new(1, 2, 3)]);
    stashes.disturb(older, &first.server, &first.device.ident, &now);
    assert_eq!(stashes.phase(middle), Some(Phase::Settled));
    assert_eq!(stashes.relatives(middle, true), [older]);
    assert_eq!(stashes.relatives(middle, false), [newest]);
}

#[test]
fn an_adopted_stash_that_was_restored_gives_only_its_age() {
    let mut stashes = Stashes::default();
    let older = add(&mut stashes, stash_of("kbd", "Rainbow"));
    add(&mut stashes, alias_of("Direct"));
    stashes.settle(older);
    let own = ident("kbd", "HID: /dev/hidraw1");
    let got = adopt(&mut stashes, &server("::1"), &own, saved("Static"));
    assert_eq!((got.id, got.saved), (older, saved("Static")));
}

#[test]
fn a_restashed_original_keeps_its_place() {
    let mut stashes = Stashes::default();
    let older = add(&mut stashes, stash_of("kbd", "Rainbow"));
    let newer = add(&mut stashes, alias_of("Direct"));
    let own = ident("kbd", "HID: /dev/hidraw1");
    let got = adopt(&mut stashes, &server("::1"), &own, saved("Direct"));
    assert_eq!(stashes.put(got.id, stash_of("kbd", "Rainbow")), older);
    assert_eq!(stashes.ids(), [older, newer]);
}

#[test]
fn an_older_stash_of_a_controller_is_never_overwritten() {
    let mut stashes = Stashes::default();
    let id = add(&mut stashes, stash_of("kbd", "Rainbow"));
    // The app's own state, read after a failed restore.
    assert_eq!(add(&mut stashes, stash_of("kbd", "Direct")), id);
    assert_eq!(modes_pending(&stashes), ["Rainbow"]);
}

#[test]
fn a_replugged_controller_is_found_by_name_and_serial() {
    let mouse = ident("Mouse", "HID: /dev/hidraw2");
    let a = with_serial("SN1", kbd(1));
    let moved = with_serial("SN1", kbd(4));
    let want = known(&a, &[&mouse]);
    assert_eq!(want.find(&[mouse.clone(), a.clone()]), Some(1), "exact");
    assert_eq!(want.find(&[mouse.clone(), moved.clone()]), Some(1), "moved");
    assert_eq!(want.find(&[kbd(4)]), Some(0), "serial not readable now");
    assert_eq!(want.find(&[mouse]), None, "gone");
    let stranger = with_serial("SN2", kbd(4));
    assert_eq!(want.find(std::slice::from_ref(&stranger)), None);
    assert_eq!(want.find(&[stranger, moved.clone()]), Some(1));
    let twin = with_serial("SN1", kbd(9));
    assert_eq!(want.find(&[moved, twin]), None, "two candidates");
}

#[test]
fn a_twin_without_a_serial_is_not_taken_for_the_controller() {
    let want = known(&kbd(1), &[&kbd(2)]);
    assert_eq!(want.find(&[kbd(2)]), None, "only the twin is left");
    assert_eq!(want.find(&[kbd(2), kbd(5)]), Some(1), "the newcomer");
    assert_eq!(want.find(&[kbd(5)]), None, "either of the two");
    assert_eq!(want.find(&[kbd(5), kbd(6)]), None, "both moved");
    // Serials decide even then.
    let want = known(&with_serial("SN1", kbd(1)), &[&with_serial("SN2", kbd(2))]);
    assert_eq!(want.find(&[with_serial("SN1", kbd(5))]), Some(0));
}

#[test]
fn a_stash_follows_its_replugged_controller() {
    let mut stashes = Stashes::default();
    add(&mut stashes, stash_of("kbd", "Rainbow"));
    let moved = ident("kbd", "HID: /dev/hidraw4");
    stashes.follow(&server("192.168.2.11"), &known(&moved, &[]));
    assert_eq!(
        adopt(&mut stashes.clone(), &server("::1"), &moved, saved("x")).saved,
        saved("x"),
        "another server says nothing about it"
    );
    stashes.follow(&server("localhost"), &known(&moved, &[]));
    assert_eq!(
        adopt(&mut stashes, &server("::1"), &moved, saved("x")).saved,
        saved("Rainbow")
    );
}

#[test]
fn two_stashes_of_one_controller_leave_the_older() {
    // Taken over at hidraw4 while it could not be told whether that was it or its twin.
    let mut stashes = Stashes::default();
    add(
        &mut stashes,
        Stash {
            device: known(&kbd(1), &[&kbd(2)]),
            ..stash_of("kbd", "Rainbow")
        },
    );
    add(
        &mut stashes,
        Stash {
            device: known(&kbd(4), &[]),
            ..stash_of("kbd", "Direct")
        },
    );
    stashes.follow(&server("localhost"), &known(&kbd(4), &[]));
    assert_eq!(modes_pending(&stashes), ["Rainbow", "Direct"], "ambiguous");
    // The twin is back in its place, so hidraw4 is the first one.
    stashes.follow(&server("localhost"), &known(&kbd(4), &[&kbd(2)]));
    assert_eq!(modes_pending(&stashes), ["Rainbow"]);
}

#[test]
fn near_colours_count_as_restored_only_if_the_app_did_not_put_them_there() {
    let own = |mode: &str| Saved {
        colors: vec![Color::new(12, 12, 12)],
        mode: mode.to_owned(),
    };
    let mut t = trace();
    let near = [Color::new(8, 8, 8)];
    let done = |mode: &str, t: &Trace, colors: &[Color]| {
        already_restored(&own(mode), t, &showing(mode, colors))
    };
    assert!(done("Static", &t, &near), "quantised");
    assert!(!done("Direct", &t, &near), "the live mode");
    assert!(done("Direct", &t, &[Color::new(12, 12, 12)]), "exact");
    t.wrote(&near);
    assert!(!done("Static", &t, &near), "one of the app's frames");
    assert!(
        !already_restored(&own("Static"), &t, &showing("Rainbow", &near)),
        "another mode"
    );
}

/// Two machines: the newer one still shows its own session's frame, although the older entry was
/// put back after that session. So that was another device.
#[test]
fn a_device_as_its_session_left_it_disturbs_nothing() {
    let disturbed = |older: Saved, now: &DeviceState| {
        let mut stashes = Stashes::default();
        let id = add(
            &mut stashes,
            Stash {
                saved: older,
                ..stash_of("kbd", "x")
            },
        );
        let mut session = alias_of("Direct");
        session.trace.wrote(&[Color::new(0, 0, 0)]);
        let newer = add(&mut stashes, session);
        stashes.settle(id);
        let NewerAt(pc, kbd) = newer_at();
        stashes.disturb(newer, &pc, &kbd, now);
        stashes.disturbed() == [id]
    };
    let frame = [APP]; // in `trace()`
    assert!(!disturbed(saved("Rainbow"), &showing("Direct", &frame)));
    assert!(disturbed(saved("Rainbow"), &showing("Rainbow", &frame)));
    let near = [Color::new(201, 0, 0)];
    assert!(
        disturbed(saved("Rainbow"), &showing("Direct", &near)),
        "only an exact frame counts"
    );
    let dark = [Color::new(0, 0, 0)];
    assert!(
        disturbed(saved("Rainbow"), &showing("Direct", &dark)),
        "a restarted server shows a blank buffer too"
    );
    // The older one's original is that very frame.
    let own = Saved {
        colors: frame.to_vec(),
        mode: "Direct".to_owned(),
    };
    assert!(disturbed(own, &showing("Direct", &frame)));
}

#[test]
fn a_restored_stash_takes_what_a_failed_take_over_read() {
    let mut stashes = Stashes::default();
    let older = add(&mut stashes, stash_of("kbd", "Rainbow"));
    add(&mut stashes, alias_of("Direct"));
    stashes.settle(older);
    assert_eq!(add(&mut stashes, stash_of("kbd", "Static")), older);
    assert_eq!(modes_pending(&stashes), ["Static", "Direct"]);
    assert_eq!(stashes.phase(older), Some(Phase::Due));
}
