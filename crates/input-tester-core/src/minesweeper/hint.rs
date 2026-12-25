//! The hint: a small solver over what the player can see. Flags are ignored (they may be
//! wrong); only opened numbers count.
//!
//! Rules, repeated until nothing new is learned:
//! - a number whose mines are all known: its other unknown neighbours are safe;
//! - a number with as many unknown neighbours as mines left: they are all mines;
//! - two numbers where one's unknown neighbours are a subset of the other's: the difference
//!   holds exactly the difference in mines (the 1-1 and 1-2 patterns).

use serde::Serialize;

use super::{GameState, Minesweeper};
use crate::keys::KeyCode;

/// What the hint found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HintKind {
    /// Certainly no mine: open it.
    Safe,
    /// Certainly a mine (and not flagged yet): flag it.
    Mine,
    /// Nothing is certain: this key has the lowest estimated chance of a mine.
    Guess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Hint {
    pub kind: HintKind,
    pub code: KeyCode,
}

/// One opened number: its unknown neighbours and how many mines are among them.
struct Constraint {
    unknown: Vec<usize>,
    mines: usize,
}

impl Minesweeper {
    /// The best next move, or `None` when the game is not running.
    #[must_use]
    pub fn hint(&self) -> Option<Hint> {
        if self.state != GameState::Playing || self.cells.is_empty() {
            return None;
        }
        let hint = |kind, i: usize| {
            Some(Hint {
                kind,
                code: self.cells[i].code,
            })
        };
        // Before the first press every key is safe (the first reveal never hits a mine).
        if !self.placed {
            return hint(HintKind::Safe, self.cells.len() / 2);
        }
        let known = self.deduce();
        // Hidden and not flagged: a flagged key cannot be opened.
        let hidden = |i: &usize| self.cells[*i].revealed_at.is_none() && !self.cells[*i].flagged;
        let all = 0..self.cells.len();
        if let Some(i) = all
            .clone()
            .filter(hidden)
            .find(|&i| known[i] == Some(false))
        {
            return hint(HintKind::Safe, i);
        }
        if let Some(i) = all.clone().filter(hidden).find(|&i| known[i] == Some(true)) {
            return hint(HintKind::Mine, i);
        }
        self.best_guess(&known)
            .and_then(|i| hint(HintKind::Guess, i))
    }

    /// Per cell: `Some(true)` certainly a mine, `Some(false)` certainly safe, `None` unknown.
    fn deduce(&self) -> Vec<Option<bool>> {
        let mut known: Vec<Option<bool>> = self
            .cells
            .iter()
            .map(|c| c.revealed_at.is_some().then_some(false))
            .collect();
        loop {
            let constraints = self.constraints(&known);
            let mut learned = false;
            let mut set = |cells: &[usize], mine: bool, known: &mut Vec<Option<bool>>| {
                for &i in cells {
                    if known[i].is_none() {
                        known[i] = Some(mine);
                        learned = true;
                    }
                }
            };
            for c in &constraints {
                if c.mines == 0 {
                    set(&c.unknown, false, &mut known);
                } else if c.mines == c.unknown.len() {
                    set(&c.unknown, true, &mut known);
                }
            }
            for a in &constraints {
                for b in &constraints {
                    if a.unknown.len() >= b.unknown.len()
                        || !a.unknown.iter().all(|i| b.unknown.contains(i))
                    {
                        continue;
                    }
                    let rest: Vec<usize> = b
                        .unknown
                        .iter()
                        .copied()
                        .filter(|i| !a.unknown.contains(i))
                        .collect();
                    let Some(mines) = b.mines.checked_sub(a.mines) else {
                        continue;
                    };
                    if mines == 0 {
                        set(&rest, false, &mut known);
                    } else if mines == rest.len() {
                        set(&rest, true, &mut known);
                    }
                }
            }
            if !learned {
                return known;
            }
        }
    }

    /// Every opened number, reduced by what is already known.
    fn constraints(&self, known: &[Option<bool>]) -> Vec<Constraint> {
        self.cells
            .iter()
            .enumerate()
            .filter(|(_, c)| c.revealed_at.is_some() && !c.mine)
            .filter_map(|(i, c)| {
                let near = &self.neighbours[i];
                let unknown: Vec<usize> = near
                    .iter()
                    .copied()
                    .filter(|&j| known[j].is_none())
                    .collect();
                let found = near.iter().filter(|&&j| known[j] == Some(true)).count();
                let mines = usize::from(c.adjacent).checked_sub(found)?;
                (!unknown.is_empty()).then_some(Constraint { unknown, mines })
            })
            .collect()
    }

    /// The unknown hidden cell least likely to be a mine: cells next to numbers take the
    /// worst ratio of their numbers; the rest share the remaining mines evenly.
    fn best_guess(&self, known: &[Option<bool>]) -> Option<usize> {
        let constraints = self.constraints(known);
        let unknown: Vec<usize> = (0..self.cells.len())
            .filter(|&i| known[i].is_none() && !self.cells[i].flagged)
            .collect();
        let found = known.iter().filter(|k| **k == Some(true)).count();
        let left = self.mines.saturating_sub(found);
        #[allow(clippy::cast_precision_loss)] // counts of a few dozen keys
        let open_odds = left as f32 / unknown.len().max(1) as f32;
        let odds = |i: usize| {
            constraints
                .iter()
                .filter(|c| c.unknown.contains(&i))
                .map(|c| {
                    #[allow(clippy::cast_precision_loss)]
                    let ratio = c.mines as f32 / c.unknown.len() as f32;
                    ratio
                })
                .reduce(f32::max)
                .unwrap_or(open_odds)
        };
        unknown
            .into_iter()
            .min_by(|&a, &b| odds(a).total_cmp(&odds(b)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::layout::{Layout, LedMapping, tests::koorui_mk104};
    use crate::minesweeper::Field;

    /// Plays only certain hints: they must never hit a mine, and a game played by `Safe`
    /// and `Mine` hints alone (guessing only when told to) must end.
    #[test]
    fn certain_hints_are_always_right() {
        let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
        for seed in 1..200 {
            let mut g = Minesweeper::new(&map.keys, Field::Main, seed);
            let now = Instant::now();
            for _ in 0..200 {
                let Some(h) = g.hint() else { break };
                let i = g.index(h.code).unwrap_or(0);
                match h.kind {
                    HintKind::Safe => {
                        assert!(!g.cells[i].mine, "seed {seed}: safe hint on a mine");
                        g.reveal(h.code, now);
                        assert_ne!(g.state(), GameState::Lost, "seed {seed}");
                    }
                    HintKind::Mine => {
                        assert!(g.cells[i].mine, "seed {seed}: mine hint on a safe key");
                        g.toggle_flag(h.code);
                    }
                    HintKind::Guess => {
                        assert!(g.cells[i].revealed_at.is_none());
                        g.reveal(h.code, now);
                    }
                }
            }
            assert_ne!(
                g.state(),
                GameState::Playing,
                "seed {seed}: hints got stuck"
            );
        }
    }
}
