//! Minesweeper on the keyboard (the title's easter egg): the app side. A child module of
//! `state`, so it works on the app's private state directly.

use std::time::Instant;

use input_tester_core::KeyCode;
use input_tester_core::minesweeper::{Field, Game, GameState, Hint};

use super::{App, Inner, Phase};

impl App {
    /// Starts Minesweeper on the keyboard, or ends it.
    pub fn toggle_game(&self) {
        {
            let mut inner = self.lock();
            if inner.phase == Phase::Testing {
                return;
            }
            if inner.game.is_some() {
                Self::end_game(&mut inner);
            } else {
                // The game does not lock the keyboard (the header's Lock toggle does): the
                // hook observes every key anyway.
                inner.game = Some(Self::new_game(&inner));
                tracing::info!("minesweeper on");
            }
            self.push_lighting(&inner, Instant::now());
        }
        self.animate();
        self.emit();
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
        // Seconds-and-nanos of the clock are a fine seed for an easter egg.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_secs() ^ u64::from(d.subsec_nanos()));
        tracing::info!("minesweeper: new game, fields offered");
        Game::new(&inner.session.mapping().keys, seed)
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
