use super::*;
use crate::layout::{Layout, LedMapping, tests::koorui_mk104};

fn game(seed: u64) -> Minesweeper {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    Minesweeper::new(&map.keys, Field::Main, seed)
}

#[test]
fn the_first_key_pressed_picks_the_field() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let now = Instant::now();
    // Both fields are lit while choosing; keys outside both are not.
    let mut g = Game::new(&map.keys, 9);
    assert!(g.color(KeyCode("KeyG"), now).is_some() && g.color(KeyCode("Numpad5"), now).is_some());
    assert!(g.color(KeyCode("Space"), now).is_none());
    assert!(
        !g.press(KeyCode("Space"), false, now),
        "keys outside both fields do nothing"
    );
    assert!(
        !g.press(KeyCode("Numpad5"), true, now),
        "a flag does not pick a field"
    );
    assert!(g.press(KeyCode("Numpad5"), false, now));
    assert_eq!(g.view(now).field, Some(Field::Numpad));
    assert!(
        g.color(KeyCode("KeyG"), now).is_none(),
        "the other field goes dark"
    );
    assert_eq!(g.mine_keys().len(), 3);

    let mut g = Game::new(&map.keys, 9);
    g.press(KeyCode("KeyG"), false, now);
    assert_eq!(g.view(now).field, Some(Field::Main));
}

#[test]
fn a_field_given_up_front_skips_choosing() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let now = Instant::now();
    for field in [Field::Main, Field::Numpad, Field::Full] {
        let g = Game::with_field(&map.keys, field, 4);
        assert_eq!(g.field(), Some(field));
        assert!(g.mine_keys().is_empty(), "mines wait for the first reveal");
    }
    let mut g = Game::with_field(&map.keys, Field::Numpad, 4);
    assert!(
        !g.press(KeyCode("KeyG"), false, now),
        "keys of the other fields do nothing"
    );
    assert!(g.press(KeyCode("Numpad5"), false, now));
    assert_eq!(g.state(), GameState::Playing, "the first reveal is safe");
    assert_eq!(g.mine_keys().len(), 3);
}

#[test]
fn the_numpad_field_is_playable() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let mut g = Minesweeper::new(&map.keys, Field::Numpad, 5);
    assert_eq!(g.cells.len(), 17);
    assert!(g.has_key(KeyCode("Numpad5")) && g.has_key(KeyCode("NumpadEnter")));
    assert!(
        !g.has_key(KeyCode("MediaPlayPause")),
        "the media row is not part of it"
    );
    let now = Instant::now();
    g.reveal(KeyCode("Numpad5"), now);
    assert_eq!(g.mine_keys().len(), 3);
    let safe: Vec<KeyCode> = g.cells.iter().filter(|c| !c.mine).map(|c| c.code).collect();
    for code in safe {
        g.reveal(code, now);
    }
    assert_eq!(g.state(), GameState::Won);
}

#[test]
fn the_field_is_the_main_key_block() {
    let g = game(1);
    assert_eq!(g.cells.len(), 48, "13 + 12 + 12 + 11 keys");
    assert!(
        g.has_key(KeyCode("KeyQ")) && g.has_key(KeyCode("Digit1")) && g.has_key(KeyCode("Slash"))
    );
    assert!(
        !g.has_key(KeyCode("Space")) && !g.has_key(KeyCode("Enter")) && !g.has_key(KeyCode("F1"))
    );
    // Q's neighbours on a staggered board: 1, 2, W, A (and Tab is not a cell).
    let q = g.index(KeyCode("KeyQ")).unwrap_or(usize::MAX);
    let names: Vec<&str> = g.neighbours[q].iter().map(|&j| g.cells[j].code.0).collect();
    for n in ["Digit1", "Digit2", "KeyW", "KeyA"] {
        assert!(names.contains(&n), "{n} not in {names:?}");
    }
}

#[test]
fn the_first_press_is_always_safe_and_opens_an_area() {
    for seed in 1..50 {
        let mut g = game(seed);
        let now = Instant::now();
        assert!(g.reveal(KeyCode("KeyG"), now));
        assert_ne!(g.state(), GameState::Lost, "seed {seed}");
        assert_eq!(g.cells.iter().filter(|c| c.mine).count(), 8);
        // G and its neighbours are mine-free, so G is a 0 and the fill opens more cells.
        assert!(
            g.cells.iter().filter(|c| c.revealed_at.is_some()).count() > 1,
            "seed {seed}"
        );
    }
}

/// Random play must never panic: a panic on the input thread killed key handling while
/// the keyboard stayed locked.
#[test]
fn random_play_never_panics() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let codes: Vec<KeyCode> = map.keys.iter().map(|k| k.code).collect();
    let start = Instant::now();
    let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for seed in 1..300 {
        let mut game = Game::new(&map.keys, seed);
        let mut now = start;
        for _ in 0..120 {
            #[allow(clippy::cast_possible_truncation)]
            let code = codes[(next() % codes.len() as u64) as usize];
            game.press(code, next() % 4 == 0, now);
            now += Duration::from_millis(next() % 400);
            for &c in &codes {
                let _ = game.color(c, now);
                let _ = game.label(c, now);
            }
            let _ = game.view(now);
            let _ = game.is_animating(now);
            // Earlier timestamps too (lighting frames computed with an older `now`).
            for &c in &codes {
                let _ = game.color(c, start);
            }
        }
    }
}

#[test]
fn steady_colours_are_at_full_brightness_and_fades_still_animate() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let codes: Vec<KeyCode> = map.keys.iter().map(|k| k.code).collect();
    let start = Instant::now();
    let max = |rgb: Rgb| rgb.r.max(rgb.g).max(rgb.b);
    let mut saw_fade = false;
    for seed in 1..40 {
        let mut g = Game::new(&map.keys, seed);
        for (n, &code) in codes.iter().enumerate().take(30) {
            let now = start + Duration::from_secs(10 * n as u64);
            g.press(code, false, now);
            if g.state() != GameState::Playing {
                break;
            }
            for &c in &codes {
                // Long after the reveal flash: hidden, number and empty keys are steady.
                if let Some(rgb) = g.color(c, now + Duration::from_secs(5)) {
                    assert!(matches!(max(rgb), 0 | 255), "{c:?} {rgb:?} seed {seed}");
                }
                // Mid-flash: the fade passes through in-between values.
                if let Some(rgb) = g.color(c, now + FLASH / 2) {
                    saw_fade |= !matches!(max(rgb), 0 | 255);
                }
            }
        }
    }
    assert!(saw_fade, "reveal flashes no longer fade");
    assert_eq!(Rgb::new(0, 105, 30).full_brightness(), Rgb::new(0, 255, 72));
}

#[test]
fn pausing_ignores_keys_and_stops_the_clock() {
    let mut g = Game::new(&LedMapping::resolve(&koorui_mk104(), Layout::Auto).keys, 3);
    let t0 = Instant::now();
    assert!(g.press(KeyCode("KeyG"), false, t0));
    let before = g.mine_keys();
    g.set_paused(true, t0 + Duration::from_secs(10));
    assert!(g.is_paused() && g.view(t0 + Duration::from_secs(100)).paused);
    // Typing elsewhere changes nothing, and paused time does not count.
    for key in ["KeyQ", "KeyW", "Digit1", "KeyM"] {
        assert!(
            !g.press(KeyCode(key), false, t0 + Duration::from_secs(50)),
            "{key}"
        );
        assert!(
            !g.press(KeyCode(key), true, t0 + Duration::from_secs(50)),
            "{key}"
        );
    }
    assert_eq!(g.view(t0 + Duration::from_secs(100)).seconds, 10);
    g.set_paused(false, t0 + Duration::from_secs(100));
    assert_eq!(g.view(t0 + Duration::from_secs(105)).seconds, 15);
    assert_eq!(g.mine_keys(), before);
    assert!(!g.is_paused());
}

#[test]
fn a_navigation_key_picks_the_whole_keyboard() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    for starter in FULL_FIELD_STARTERS {
        let mut g = Game::new(&map.keys, 5);
        let now = Instant::now();
        // While choosing, the starters show the field; other non-field keys do not.
        assert!(g.color(KeyCode(starter), now).is_some(), "{starter}");
        assert!(g.color(KeyCode("F5"), now).is_none());
        assert!(!g.press(KeyCode("F5"), false, now));
        assert!(g.press(KeyCode(starter), false, now));
        assert_eq!(g.field(), Some(Field::Full));
        // Picking is not a move: mines are placed by the next press, which is safe.
        assert_eq!(g.mine_keys(), []);
        assert!(g.press(KeyCode("Escape"), false, now));
        assert_eq!(g.state(), GameState::Playing);
        assert_eq!(g.mine_keys().len(), 14);
    }
}

#[test]
fn the_whole_keyboard_field_excludes_shift_win_media_and_fn() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    let g = Minesweeper::new(&map.keys, Field::Full, 1);
    assert!(g.has_key(KeyCode("Escape")));
    for gone in [
        "ShiftLeft",
        "ShiftRight",
        "MetaLeft",
        "Fn",
        "MediaPlayPause",
        "AudioVolumeUp",
    ] {
        assert!(!g.has_key(KeyCode(gone)), "{gone}");
    }
    for kept in [
        "F1",
        "Space",
        "Insert",
        "ArrowUp",
        "NumpadEnter",
        "ControlLeft",
        "Tab",
        "KeyG",
    ] {
        assert!(g.has_key(KeyCode(kept)), "{kept}");
    }
    assert!(g.cells.len() > 85, "{}", g.cells.len());
    // Space touches the keys around it; F1 reaches down to the number row.
    let n = |code| g.neighbours[g.index(KeyCode(code)).unwrap_or(0)].len();
    assert!(n("Space") >= 8, "Space has {}", n("Space"));
    let f1 = g.index(KeyCode("F1")).unwrap_or(0);
    let names: Vec<&str> = g.neighbours[f1]
        .iter()
        .map(|&j| g.cells[j].code.0)
        .collect();
    assert!(
        names.contains(&"Digit1") || names.contains(&"Digit2"),
        "{names:?}"
    );
}

#[test]
fn the_first_press_never_wins_on_either_field() {
    let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
    for seed in 1..2000 {
        for (field, start) in [
            (Field::Main, "KeyG"),
            (Field::Numpad, "Numpad5"),
            (Field::Numpad, "Numpad0"),
        ] {
            let mut g = Minesweeper::new(&map.keys, field, seed);
            assert!(g.reveal(KeyCode(start), Instant::now()));
            assert_eq!(
                g.state(),
                GameState::Playing,
                "{field:?} {start} seed {seed}"
            );
            assert_eq!(
                g.cells.iter().filter(|c| c.mine).count(),
                g.mines,
                "seed {seed}"
            );
        }
    }
}

#[test]
fn flags_block_reveals_and_revealing_every_safe_cell_wins() {
    let mut g = game(7);
    let now = Instant::now();
    g.reveal(KeyCode("KeyG"), now);
    let mine = g.cells.iter().position(|c| c.mine).unwrap_or(0);
    let mine_code = g.cells[mine].code;
    assert!(g.toggle_flag(mine_code));
    assert!(
        !g.reveal(mine_code, now),
        "a flagged cell cannot be revealed"
    );
    assert_eq!(g.view(now).mines_left, 7);
    let safe: Vec<KeyCode> = g.cells.iter().filter(|c| !c.mine).map(|c| c.code).collect();
    for code in safe {
        g.reveal(code, now);
    }
    assert_eq!(g.state(), GameState::Won);
}

#[test]
fn revealing_a_mine_loses() {
    let mut g = game(3);
    let now = Instant::now();
    g.reveal(KeyCode("KeyG"), now);
    let mine = g
        .cells
        .iter()
        .find(|c| c.mine)
        .map_or(KeyCode("KeyQ"), |c| c.code);
    assert!(g.reveal(mine, now));
    assert_eq!(g.state(), GameState::Lost);
    assert_eq!(g.label(mine, now).as_deref(), Some("💣"));
    assert!(g.color(mine, now).is_some());
}

#[test]
fn hue_wheel_hits_primaries() {
    assert_eq!(hue(0.0, 1.0), Rgb::new(255, 0, 0));
    assert_eq!(hue(1.0 / 3.0, 1.0), Rgb::new(0, 255, 0));
    assert_eq!(hue(2.0 / 3.0, 1.0), Rgb::new(0, 0, 255));
}
