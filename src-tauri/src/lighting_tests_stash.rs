//! Tests of the stash rules: which controller a pending stash belongs to, and when it counts as
//! restored.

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

#[test]
fn a_controller_adopts_only_its_own_stash() {
    let mut stashes = Stashes::default();
    stashes.put(stash_of("kbd", "Rainbow"));
    stashes.put(stash_of("mouse", "Breathing"));
    // Another controller (a different first keyboard after a restart) adopts nothing.
    let stranger = ident("Other Keyboard", "HID: /dev/hidraw7");
    let local = server("localhost");
    assert_eq!(
        stashes.adopt(&local, &stranger, saved("Static")),
        (saved("Static"), None)
    );
    // The same controller adopts its own, with the frames the device still shows.
    let own = ident("kbd", "HID: /dev/hidraw1");
    let (got, inherited) = stashes.adopt(&local, &own, saved("Direct"));
    assert_eq!(got, saved("Rainbow"));
    assert_eq!(inherited, Some(trace()));
    assert_eq!(modes_pending(&stashes), ["Breathing"], "the other's stays");
}

#[test]
fn a_stash_is_not_adopted_under_another_host_name() {
    let mut stashes = Stashes::default();
    stashes.put(stash_of("kbd", "Rainbow"));
    let (pc, own) = (server("pc.lan"), ident("kbd", "HID: /dev/hidraw1"));
    // Not even if it shows the app's frame: another machine's dark keyboard does as well.
    let app = Saved {
        colors: vec![APP],
        mode: "Direct".to_owned(),
    };
    for taken in [saved("Static"), app] {
        let (got, inherited) = stashes.adopt(&pc, &own, taken.clone());
        assert_eq!((got, inherited), (taken, None));
    }
    assert_eq!(modes_pending(&stashes), ["Rainbow"]);
}

#[test]
fn a_newer_stash_is_settled_only_by_the_older_ones_lighting() {
    let mut stashes = Stashes::default();
    let older = stashes.put(stash_of("kbd", "Rainbow"));
    let app = Saved {
        colors: vec![APP],
        mode: "Direct".to_owned(),
    };
    let newer = stashes.put(Stash {
        server: server("pc.lan"),
        saved: app,
        ..stash_of("kbd", "x")
    });
    let settled = |s: &Stashes, active: &str, color: Color| {
        s.get(newer)
            .map(|s| s.is_settled(&showing(active, &[color])))
    };
    let original = Color::new(1, 2, 3);
    assert_eq!(
        settled(&stashes, "Rainbow", original),
        Some(false),
        "not yet"
    );
    stashes.restored(older);
    assert_eq!(settled(&stashes, "Rainbow", original), Some(true));
    // Another machine's keyboard, still as the app left it: gets its own back.
    assert_eq!(settled(&stashes, "Direct", APP), Some(false));
    assert_eq!(settled(&stashes, "Rainbow", APP), Some(false));
}

#[test]
fn an_older_stash_is_never_settled_by_a_newer_one() {
    let mut stashes = Stashes::default();
    let older = stashes.put(stash_of("kbd", "Rainbow"));
    let newer = stashes.put(Stash {
        server: server("pc.lan"),
        ..stash_of("kbd", "Static")
    });
    stashes.restored(newer);
    assert!(stashes.get(older).is_some_and(|s| s.aliases.is_empty()));
}

#[test]
fn an_older_stash_of_a_controller_is_never_overwritten() {
    let mut stashes = Stashes::default();
    let id = stashes.put(stash_of("kbd", "Rainbow"));
    // The app's own state, read after a failed restore.
    assert_eq!(stashes.put(stash_of("kbd", "Direct")), id);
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
    stashes.put(stash_of("kbd", "Rainbow"));
    let moved = ident("kbd", "HID: /dev/hidraw4");
    stashes.follow(&server("192.168.2.11"), &known(&moved, &[]));
    assert_eq!(
        stashes.clone().adopt(&server("::1"), &moved, saved("x")).0,
        saved("x"),
        "another server says nothing about it"
    );
    stashes.follow(&server("localhost"), &known(&moved, &[]));
    assert_eq!(
        stashes.adopt(&server("::1"), &moved, saved("x")).0,
        saved("Rainbow")
    );
}

#[test]
fn two_stashes_of_one_controller_leave_the_older() {
    // Taken over at hidraw4 while it could not be told whether that was it or its twin.
    let mut stashes = Stashes::default();
    stashes.put(Stash {
        device: known(&kbd(1), &[&kbd(2)]),
        ..stash_of("kbd", "Rainbow")
    });
    stashes.put(Stash {
        device: known(&kbd(4), &[]),
        ..stash_of("kbd", "Direct")
    });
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
