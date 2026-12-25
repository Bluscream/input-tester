//! Minesweeper on the keyboard (the title's easter egg): the app side. A child module of
//! `state`, so it works on the app's private state directly.

use std::time::Instant;

use input_tester_core::KeyCode;
use input_tester_core::minesweeper::{Field, Game, GameState, Hint};

use super::{App, Inner, Phase};
use crate::cli::GameStart;

/// A request to switch the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Switch {
    /// The title click: on (fields offered) if off, off if on.
    Toggle,
    /// The command line: on if off. A running game is kept, unless a seed is given (a new
    /// board asked for) or a field the game is not on (then it starts over on it).
    On(GameStart),
}

/// What a switch does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// Nothing.
    Keep,
    End,
    /// A new game on this field (or with the fields offered), from this seed (or the clock).
    New {
        field: Option<Field>,
        seed: Option<u64>,
    },
}

impl Change {
    fn new_game(start: GameStart) -> Self {
        Self::New {
            field: start.field,
            seed: start.seed,
        }
    }
}

/// The game as a switch sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Running {
    No,
    /// The fields are offered.
    Choosing,
    On(Field),
}

impl Running {
    fn of(game: Option<&Game>) -> Self {
        match game.map(Game::field) {
            None => Self::No,
            Some(None) => Self::Choosing,
            Some(Some(field)) => Self::On(field),
        }
    }
}

/// What `switch` does to the game. A test keeps the keyboard, so the game never starts or
/// ends during one.
fn switched(phase: Phase, running: Running, switch: Switch) -> Change {
    if phase == Phase::Testing {
        return Change::Keep;
    }
    match (switch, running) {
        (Switch::Toggle, Running::Choosing | Running::On(_)) => Change::End,
        (Switch::Toggle, Running::No) => Change::New {
            field: None,
            seed: None,
        },
        (Switch::On(start), Running::No) => Change::new_game(start),
        (Switch::On(start), _) if start.seed.is_some() => Change::new_game(start),
        (Switch::On(GameStart { field: None, .. }), _) => Change::Keep,
        (
            Switch::On(GameStart {
                field: Some(want), ..
            }),
            Running::On(field),
        ) if field == want => Change::Keep,
        // A field asked for that the game is not on.
        (Switch::On(start), _) => Change::new_game(start),
    }
}

impl App {
    /// Starts Minesweeper on the keyboard, or ends it.
    pub fn toggle_game(&self) {
        self.switch_game(Switch::Toggle);
    }

    /// Opens `KeySweeper` from the command line (see [`Switch::On`]), paused if asked; not
    /// during a test.
    pub fn open_game(&self, start: GameStart) {
        self.switch_game(Switch::On(start));
    }

    fn switch_game(&self, switch: Switch) {
        {
            let mut inner = self.lock();
            let change = switched(inner.phase, Running::of(inner.game.as_ref()), switch);
            match change {
                Change::Keep => {}
                Change::End => Self::end_game(&mut inner),
                Change::New { field, seed } => {
                    // The game does not lock the keyboard (the header's Lock toggle does): the
                    // hook observes every key anyway.
                    let seed_used = seed.unwrap_or_else(Self::seed);
                    let game = {
                        let keys = &inner.session.mapping().keys;
                        match field {
                            None => Game::new(keys, seed_used),
                            Some(field) => Game::with_field(keys, field, seed_used),
                        }
                    };
                    inner.game = Some(game);
                    tracing::info!(?field, seed = seed_used, "minesweeper on");
                }
            }
            let paused = matches!(switch, Switch::On(GameStart { paused: true, .. }))
                && inner.phase == Phase::Setup
                && Self::pause_game(&mut inner);
            if change == Change::Keep && !paused {
                return;
            }
            self.push_lighting(&inner, Instant::now());
        }
        self.animate();
        self.emit();
    }

    /// Pauses a game on a picked field (`--paused`). Returns whether that changed anything.
    fn pause_game(inner: &mut Inner) -> bool {
        match inner.game.as_mut() {
            Some(game) if game.field().is_some() && !game.is_paused() => {
                game.set_paused(true, Instant::now());
                tracing::info!("minesweeper: started paused");
                true
            }
            _ => false,
        }
    }

    /// Starts over (fields offered again), from the mouse; any time during a game.
    pub fn restart_game(&self) {
        {
            let mut inner = self.lock();
            if inner.game.is_none() {
                return;
            }
            inner.game = Some(Self::new_game(&inner));
            self.push_lighting(&inner, Instant::now());
        }
        self.animate();
        self.emit();
    }

    /// The game bar's Hint button: makes the suggested key blink and returns it.
    pub fn game_hint(&self) -> Option<Hint> {
        let hint = {
            let mut inner = self.lock();
            let hint = inner.game.as_mut()?.show_hint(Instant::now());
            tracing::info!(?hint, "minesweeper: hint");
            self.push_lighting(&inner, Instant::now());
            hint
        };
        self.animate();
        self.emit();
        hint
    }

    /// Pauses or resumes the game (the game bar's button), so the player can type elsewhere.
    pub fn toggle_pause(&self) {
        {
            let mut inner = self.lock();
            let Some(game) = inner.game.as_mut() else {
                return;
            };
            let paused = !game.is_paused();
            game.set_paused(paused, Instant::now());
            tracing::info!(paused = game.is_paused(), "minesweeper: pause toggled");
        }
        self.emit();
    }

    /// Ends the game, if one is running (exit combo, failsafe).
    pub(super) fn stop_game(&self) {
        {
            let mut inner = self.lock();
            if inner.game.is_none() {
                return;
            }
            Self::end_game(&mut inner);
            self.push_lighting(&inner, Instant::now());
        }
        self.emit();
    }

    fn end_game(inner: &mut Inner) {
        inner.game = None;
        tracing::info!("minesweeper off");
    }

    /// A new game; the first key pressed picks the field.
    fn new_game(inner: &Inner) -> Game {
        tracing::info!("minesweeper: new game, fields offered");
        Game::new(&inner.session.mapping().keys, Self::seed())
    }

    /// Seconds-and-nanos of the clock are a fine seed for an easter egg.
    fn seed() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_secs() ^ u64::from(d.subsec_nanos()))
    }

    /// Feeds a key press to the game. Returns `true` if the game took it.
    pub(super) fn game_key(inner: &mut Inner, code: KeyCode, down: bool) -> bool {
        let Some(state) = inner.game.as_ref().map(Game::state) else {
            return false;
        };
        // Paused: every key (Esc and Enter included) belongs to whatever the player types in.
        if !down || inner.game.as_ref().is_some_and(Game::is_paused) {
            return false;
        }
        let now = Instant::now();
        let shift = inner
            .session
            .held()
            .iter()
            .any(|k| k.0 == "ShiftLeft" || k.0 == "ShiftRight");
        // On the whole keyboard Esc is a cell; that game is ended with the mouse.
        let full = inner.game.as_ref().and_then(Game::field) == Some(Field::Full);
        match code.0 {
            "Escape" if !full => Self::end_game(inner),
            "Enter" | "F2" if state != GameState::Playing => {
                inner.game = Some(Self::new_game(inner));
            }
            _ => {
                tracing::debug!(key = code.0, shift, held = ?inner.session.held(), "minesweeper: move");
                if let Some(game) = inner.game.as_mut() {
                    let had_mines = !game.mine_keys().is_empty();
                    game.press(code, shift, now);
                    if !had_mines {
                        tracing::debug!(mines = ?game.mine_keys(), "minesweeper: mines placed");
                    }
                    if game.state() != state {
                        tracing::info!(state = ?game.state(), "minesweeper: game over");
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Field, GameStart, Phase, Running, Switch, switched};

    const SETUP: Phase = Phase::Setup;
    const CHOOSING: Running = Running::Choosing;
    const NONE: Running = Running::No;

    fn on(field: Option<Field>, seed: Option<u64>) -> Switch {
        Switch::On(GameStart {
            field,
            seed,
            paused: false,
        })
    }

    fn new(field: Option<Field>, seed: Option<u64>) -> Change {
        Change::New { field, seed }
    }

    #[test]
    fn keysweeper_switch_opens_but_never_closes() {
        assert_eq!(switched(SETUP, NONE, on(None, None)), new(None, None));
        for running in [CHOOSING, Running::On(Field::Numpad)] {
            assert_eq!(
                switched(SETUP, running, on(None, None)),
                Change::Keep,
                "a running game is kept, not restarted"
            );
        }
    }

    #[test]
    fn field_switch_starts_on_that_field() {
        let numpad = on(Some(Field::Numpad), None);
        let want = new(Some(Field::Numpad), None);
        assert_eq!(switched(SETUP, NONE, numpad), want);
        assert_eq!(
            switched(SETUP, CHOOSING, numpad),
            want,
            "the offered fields give way to the asked one"
        );
        assert_eq!(
            switched(SETUP, Running::On(Field::Main), numpad),
            want,
            "another field starts over on the asked one"
        );
        assert_eq!(
            switched(SETUP, Running::On(Field::Numpad), numpad),
            Change::Keep,
            "a game already on that field is kept"
        );
    }

    #[test]
    fn a_seed_always_deals_a_new_board() {
        for running in [NONE, CHOOSING, Running::On(Field::Full)] {
            assert_eq!(
                switched(SETUP, running, on(Some(Field::Full), Some(9))),
                new(Some(Field::Full), Some(9))
            );
            assert_eq!(
                switched(SETUP, running, on(None, Some(9))),
                new(None, Some(9))
            );
        }
    }

    #[test]
    fn paused_alone_does_not_restart() {
        let paused = Switch::On(GameStart {
            field: Some(Field::Main),
            seed: None,
            paused: true,
        });
        assert_eq!(
            switched(SETUP, Running::On(Field::Main), paused),
            Change::Keep
        );
    }

    #[test]
    fn title_click_toggles() {
        assert_eq!(switched(SETUP, NONE, Switch::Toggle), new(None, None));
        for running in [CHOOSING, Running::On(Field::Full)] {
            assert_eq!(switched(SETUP, running, Switch::Toggle), Change::End);
        }
    }

    #[test]
    fn nothing_changes_during_a_test() {
        for running in [NONE, CHOOSING, Running::On(Field::Main)] {
            for switch in [
                on(None, None),
                on(Some(Field::Full), Some(1)),
                Switch::Toggle,
            ] {
                assert_eq!(switched(Phase::Testing, running, switch), Change::Keep);
            }
        }
    }
}
