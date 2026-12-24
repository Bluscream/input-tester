//! Minesweeper on the keyboard (an easter egg): the main key block is the minefield, played by
//! pressing keys, with colours for the keyboard LEDs and the on-screen board.

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::{color::Rgb, keys::KeyCode, layout::LayoutKey};

/// Keys whose centres are closer than this (in key units) are neighbours. Covers the row
/// stagger (0.25–0.5u) and diagonals, but not keys two apart.
const NEIGHBOUR_DISTANCE: f32 = 1.6;
/// Delay per key unit of distance for the reveal ripple.
const RIPPLE_PER_UNIT: Duration = Duration::from_millis(45);
/// How long a revealed cell takes to settle from its white flash to its colour.
const FLASH: Duration = Duration::from_millis(260);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GameState {
    Playing,
    Won,
    Lost,
}

#[derive(Debug, Clone)]
struct Cell {
    code: KeyCode,
    centre: (f32, f32),
    mine: bool,
    flagged: bool,
    /// When it was revealed (plus its ripple delay); `None` while hidden.
    revealed_at: Option<Instant>,
    adjacent: u8,
}

#[derive(Debug, Clone)]
pub struct Minesweeper {
    cells: Vec<Cell>,
    neighbours: Vec<Vec<usize>>,
    mines: usize,
    placed: bool,
    state: GameState,
    ended_at: Option<Instant>,
    /// The mine that was hit.
    boom: Option<usize>,
    started_at: Option<Instant>,
    rng: u64,
}

/// What the UI shows above the board.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub state: GameState,
    pub mines_left: i64,
    pub seconds: u64,
}

/// The playable keys: plain 1u keys of the four main rows (number row to bottom letter row).
#[must_use]
pub fn is_field_key(key: &LayoutKey) -> bool {
    let [x, y, w, h] = key.rect;
    key.testable
        && (w - 1.0).abs() < 0.01
        && (h - 1.0).abs() < 0.01
        && (1.4..=4.6).contains(&y)
        && x < 13.6
}

impl Minesweeper {
    /// A new game over `keys` (only field keys are used) with `mines` mines; `seed` varies it.
    #[must_use]
    pub fn new(keys: &[LayoutKey], mines: usize, seed: u64) -> Self {
        let cells: Vec<Cell> = keys
            .iter()
            .filter(|k| is_field_key(k))
            .map(|k| Cell {
                code: k.code,
                centre: (k.rect[0] + k.rect[2] / 2.0, k.rect[1] + k.rect[3] / 2.0),
                mine: false,
                flagged: false,
                revealed_at: None,
                adjacent: 0,
            })
            .collect();
        let neighbours = cells
            .iter()
            .enumerate()
            .map(|(i, a)| {
                cells
                    .iter()
                    .enumerate()
                    .filter(|&(j, b)| i != j && dist(a.centre, b.centre) < NEIGHBOUR_DISTANCE)
                    .map(|(j, _)| j)
                    .collect()
            })
            .collect();
        let mines = mines.min(cells.len().saturating_sub(10));
        Self {
            cells,
            neighbours,
            mines,
            placed: false,
            state: GameState::Playing,
            ended_at: None,
            boom: None,
            started_at: None,
            rng: seed | 1,
        }
    }

    fn index(&self, code: KeyCode) -> Option<usize> {
        self.cells.iter().position(|c| c.code == code)
    }

    #[must_use]
    pub fn has_key(&self, code: KeyCode) -> bool {
        self.index(code).is_some()
    }

    #[must_use]
    pub fn state(&self) -> GameState {
        self.state
    }

    /// xorshift64: plenty for shuffling mines, and no dependency.
    fn next(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    /// Places the mines away from the first pressed key and its neighbours (a fair start).
    fn place_mines(&mut self, first: usize) {
        let mut safe = self.neighbours[first].clone();
        safe.push(first);
        let mut candidates: Vec<usize> = (0..self.cells.len())
            .filter(|i| !safe.contains(i))
            .collect();
        for _ in 0..self.mines.min(candidates.len()) {
            // The modulo of a u64 by a small length fits in usize.
            #[allow(clippy::cast_possible_truncation)]
            let pick = (self.next() % candidates.len() as u64) as usize;
            let i = candidates.swap_remove(pick);
            self.cells[i].mine = true;
        }
        for i in 0..self.cells.len() {
            let n = self.neighbours[i]
                .iter()
                .filter(|&&j| self.cells[j].mine)
                .count();
            self.cells[i].adjacent = u8::try_from(n).unwrap_or(u8::MAX);
        }
        self.placed = true;
    }

    /// Reveals the key's cell (flood-filling empty areas). Returns `true` if anything changed.
    pub fn reveal(&mut self, code: KeyCode, now: Instant) -> bool {
        let Some(start) = self.index(code) else {
            return false;
        };
        if self.state != GameState::Playing
            || self.cells[start].flagged
            || self.cells[start].revealed_at.is_some()
        {
            return false;
        }
        if !self.placed {
            self.place_mines(start);
            self.started_at = Some(now);
        }
        if self.cells[start].mine {
            self.cells[start].revealed_at = Some(now);
            self.boom = Some(start);
            self.state = GameState::Lost;
            self.ended_at = Some(now);
            return true;
        }
        // Flood fill from the pressed key; each cell's flash is delayed by its distance.
        let origin = self.cells[start].centre;
        let mut stack = vec![start];
        while let Some(i) = stack.pop() {
            if self.cells[i].revealed_at.is_some() || self.cells[i].flagged {
                continue;
            }
            let delay = RIPPLE_PER_UNIT.mul_f32(dist(origin, self.cells[i].centre));
            self.cells[i].revealed_at = Some(now + delay);
            if self.cells[i].adjacent == 0 {
                stack.extend(self.neighbours[i].iter().copied());
            }
        }
        if self.cells.iter().all(|c| c.mine || c.revealed_at.is_some()) {
            self.state = GameState::Won;
            self.ended_at = Some(now);
        }
        true
    }

    /// Places or removes a flag on a hidden cell.
    pub fn toggle_flag(&mut self, code: KeyCode) -> bool {
        let Some(i) = self.index(code) else {
            return false;
        };
        if self.state != GameState::Playing || self.cells[i].revealed_at.is_some() {
            return false;
        }
        self.cells[i].flagged = !self.cells[i].flagged;
        true
    }

    #[must_use]
    pub fn view(&self, now: Instant) -> GameView {
        let flags = self.cells.iter().filter(|c| c.flagged).count();
        let end = self.ended_at.unwrap_or(now);
        GameView {
            state: self.state,
            mines_left: i64::try_from(self.mines).unwrap_or(0) - i64::try_from(flags).unwrap_or(0),
            seconds: self
                .started_at
                .map_or(0, |s| end.duration_since(s).as_secs()),
        }
    }

    /// The text shown on the key on screen.
    #[must_use]
    pub fn label(&self, code: KeyCode, now: Instant) -> Option<String> {
        let c = &self.cells[self.index(code)?];
        let revealed = c.revealed_at.is_some_and(|t| now >= t);
        Some(
            if c.mine && (self.state == GameState::Lost || (self.state == GameState::Won)) {
                if self.state == GameState::Won {
                    "⚑".into()
                } else {
                    "💣".into()
                }
            } else if c.flagged {
                "⚑".into()
            } else if revealed && c.adjacent > 0 {
                c.adjacent.to_string()
            } else {
                String::new()
            },
        )
    }

    /// The colour of a key at `now` (`None` for keys outside the field).
    #[must_use]
    pub fn color(&self, code: KeyCode, now: Instant) -> Option<Rgb> {
        let i = self.index(code)?;
        let c = &self.cells[i];
        if let Some(end) = self.ended_at {
            let t = now.duration_since(end).as_secs_f32();
            match self.state {
                // A rainbow wave across the board.
                GameState::Won => return Some(hue(c.centre.0 * 0.09 - t * 0.6, 1.0)),
                GameState::Lost if c.mine => {
                    let hit = self.boom == Some(i);
                    let pulse = 0.55 + 0.45 * (t * if hit { 9.0 } else { 5.0 }).sin();
                    return Some(Rgb::new(255, if hit { 40 } else { 0 }, 0).scaled(100.0 * pulse));
                }
                _ => {}
            }
        }
        if c.flagged {
            let pulse = 0.65 + 0.35 * (now.elapsed_since_or_zero(self.started_at) * 4.0).sin();
            return Some(Rgb::new(170, 60, 255).scaled(100.0 * pulse));
        }
        let Some(at) = c.revealed_at else {
            return Some(Rgb::new(20, 50, 160)); // hidden: deep blue
        };
        if now < at {
            return Some(Rgb::new(20, 50, 160)); // the ripple has not reached it yet
        }
        let settled = number_color(c.adjacent);
        let k = (now.duration_since(at).as_secs_f32() / FLASH.as_secs_f32()).min(1.0);
        Some(Rgb::WHITE.lerp(settled, k))
    }

    /// Whether colours are still changing (ripples, pulses, end animations).
    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.ended_at.is_some()
            || self.cells.iter().any(|c| c.flagged)
            || self
                .cells
                .iter()
                .any(|c| c.revealed_at.is_some_and(|t| now < t + FLASH))
    }
}

/// Seconds since `start` (0 without one); a small helper for pulse phases.
trait ElapsedSince {
    fn elapsed_since_or_zero(&self, start: Option<Instant>) -> f32;
}

impl ElapsedSince for Instant {
    fn elapsed_since_or_zero(&self, start: Option<Instant>) -> f32 {
        start.map_or(0.0, |s| self.duration_since(s).as_secs_f32())
    }
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Classic Minesweeper number colours (bright, for LEDs); 0 is a soft white.
fn number_color(n: u8) -> Rgb {
    match n {
        0 => Rgb::new(40, 40, 48),
        1 => Rgb::new(0, 110, 255),
        2 => Rgb::new(0, 210, 60),
        3 => Rgb::new(255, 200, 0),
        4 => Rgb::new(255, 110, 0),
        5 => Rgb::new(255, 0, 0),
        6 => Rgb::new(255, 0, 170),
        7 => Rgb::new(0, 230, 230),
        _ => Rgb::WHITE,
    }
}

/// A fully saturated colour on the hue wheel (`turns` wraps around), at `value` brightness.
fn hue(turns: f32, value: f32) -> Rgb {
    let sector = turns.rem_euclid(1.0) * 6.0;
    let rising = 1.0 - (sector % 2.0 - 1.0).abs();
    let (red, green, blue) = match sector {
        s if s < 1.0 => (1.0, rising, 0.0),
        s if s < 2.0 => (rising, 1.0, 0.0),
        s if s < 3.0 => (0.0, 1.0, rising),
        s if s < 4.0 => (0.0, rising, 1.0),
        s if s < 5.0 => (rising, 0.0, 1.0),
        _ => (1.0, 0.0, rising),
    };
    // Each channel is within 0..=1, so the product fits in u8.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let channel = |v: f32| (v * value * 255.0).round() as u8;
    Rgb::new(channel(red), channel(green), channel(blue))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Layout, LedMapping, tests::koorui_mk104};

    fn game(seed: u64) -> Minesweeper {
        let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
        Minesweeper::new(&map.keys, 8, seed)
    }

    #[test]
    fn the_field_is_the_main_key_block() {
        let g = game(1);
        assert_eq!(g.cells.len(), 48, "13 + 12 + 12 + 11 keys");
        assert!(
            g.has_key(KeyCode("KeyQ"))
                && g.has_key(KeyCode("Digit1"))
                && g.has_key(KeyCode("Slash"))
        );
        assert!(
            !g.has_key(KeyCode("Space"))
                && !g.has_key(KeyCode("Enter"))
                && !g.has_key(KeyCode("F1"))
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
}
