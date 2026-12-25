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
    /// Paused since then (keys ignored, clock stopped).
    paused_at: Option<Instant>,
    /// Time spent paused before the current pause, left out of the clock.
    paused_total: Duration,
    rng: u64,
    field: Field,
}

/// What the UI shows above the board.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    pub state: GameState,
    pub mines_left: i64,
    /// `None` while the player has not picked a field yet.
    pub field: Option<Field>,
    pub seconds: u64,
    pub paused: bool,
}

/// The playable keys: plain 1u keys of the four main rows (number row to bottom letter row).
#[must_use]
pub fn is_field_key(key: &LayoutKey, field: Field) -> bool {
    let [x, y, w, h] = key.rect;
    match field {
        Field::Main => {
            key.testable
                && (w - 1.0).abs() < 0.01
                && (h - 1.0).abs() < 0.01
                && (1.4..=4.6).contains(&y)
                && x < 13.6
        }
        // The number pad below the media row, tall Enter/+ and wide 0 included.
        Field::Numpad => key.testable && x >= 18.4 && y >= 1.4,
        // Every key the hook sees, except: media keys and the knob (no LEDs on many boards,
        // the shell acts on them), Shift (the flag modifier) and Win (opens the Start menu,
        // the keyboard is not locked). Esc is a cell too: this field is started and ended
        // with the mouse.
        Field::Full => {
            let code = key.code.0;
            key.testable
                && !code.starts_with("Media")
                && !code.starts_with("Audio")
                && !matches!(code, "ShiftLeft" | "ShiftRight" | "MetaLeft" | "MetaRight")
        }
    }
}

/// Keys that pick the whole keyboard as the first press (they are in neither smaller field).
pub const FULL_FIELD_STARTERS: [&str; 6] =
    ["Insert", "Home", "PageUp", "Delete", "End", "PageDown"];

/// Which part of the keyboard is the minefield.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Field {
    /// The main block: number row to bottom letter row (48 keys).
    Main,
    /// The number pad (17 keys).
    Numpad,
    /// The whole keyboard (about 95 keys on a full-size board).
    Full,
}

impl Field {
    /// A sensible mine count for the field.
    #[must_use]
    pub fn mines(self) -> usize {
        match self {
            Self::Main => 8,
            Self::Numpad => 3,
            Self::Full => 14,
        }
    }

    /// Whether two keys are neighbours. The small fields compare centres; the whole
    /// keyboard has wide keys (Space) and gaps between clusters, so there keys whose
    /// outlines touch or nearly touch (including diagonally) are neighbours.
    fn neighbours(self, a: &[f32; 4], b: &[f32; 4]) -> bool {
        match self {
            Self::Main | Self::Numpad => dist(centre(a), centre(b)) < NEIGHBOUR_DISTANCE,
            Self::Full => {
                let gap = |a0: f32, a1: f32, b0: f32, b1: f32| (a0.max(b0) - a1.min(b1)).max(0.0);
                gap(a[0], a[0] + a[2], b[0], b[0] + b[2]) < FULL_NEIGHBOUR_GAP
                    && gap(a[1], a[1] + a[3], b[1], b[1] + b[3]) < FULL_NEIGHBOUR_GAP
            }
        }
    }
}

/// Outline gap (key units) under which two keys of the whole-keyboard field touch: bridges
/// the spacing between the function row and the number row and between key clusters.
const FULL_NEIGHBOUR_GAP: f32 = 0.55;

fn centre(r: &[f32; 4]) -> (f32, f32) {
    (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
}

impl Minesweeper {
    /// A new game over `keys` (only field keys are used) with `mines` mines; `seed` varies it.
    #[must_use]
    pub fn new(keys: &[LayoutKey], field: Field, seed: u64) -> Self {
        let mines = field.mines();
        let keys: Vec<&LayoutKey> = keys.iter().filter(|k| is_field_key(k, field)).collect();
        let cells: Vec<Cell> = keys
            .iter()
            .map(|k| Cell {
                code: k.code,
                centre: centre(&k.rect),
                mine: false,
                flagged: false,
                revealed_at: None,
                adjacent: 0,
            })
            .collect();
        let neighbours = keys
            .iter()
            .enumerate()
            .map(|(i, a)| {
                keys.iter()
                    .enumerate()
                    .filter(|&(j, b)| i != j && field.neighbours(&a.rect, &b.rect))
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
            paused_at: None,
            paused_total: Duration::ZERO,
            rng: seed | 1,
            field,
        }
    }

    fn index(&self, code: KeyCode) -> Option<usize> {
        self.cells.iter().position(|c| c.code == code)
    }

    /// Where the mines are (empty until the first reveal places them). For debug logging.
    #[must_use]
    pub fn mine_keys(&self) -> Vec<KeyCode> {
        self.cells
            .iter()
            .filter(|c| c.mine)
            .map(|c| c.code)
            .collect()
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

    /// Places the mines away from the first pressed key and its neighbours (a fair start),
    /// re-rolling any layout where that first press alone would open every safe key (an
    /// instant win). If the generous safe zone keeps doing that (tiny fields), only the
    /// pressed key itself is kept safe.
    fn place_mines(&mut self, first: usize) {
        const TRIES: usize = 64;
        let mut zone = self.neighbours[first].clone();
        zone.push(first);
        for attempt in 0..TRIES * 2 {
            let safe: &[usize] = if attempt < TRIES { &zone } else { &[first] };
            self.lay_mines(safe);
            if !self.first_reveal_wins(first) {
                break;
            }
        }
        self.placed = true;
    }

    /// One random layout with no mine on `safe`, plus the adjacency counts.
    fn lay_mines(&mut self, safe: &[usize]) {
        for c in &mut self.cells {
            c.mine = false;
        }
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
    }

    /// Whether revealing `first` on a fresh board would flood-fill every safe cell.
    fn first_reveal_wins(&self, first: usize) -> bool {
        let mut open = vec![false; self.cells.len()];
        let mut stack = vec![first];
        while let Some(i) = stack.pop() {
            if open[i] || self.cells[i].mine {
                continue;
            }
            open[i] = true;
            if self.cells[i].adjacent == 0 {
                stack.extend(self.neighbours[i].iter().copied());
            }
        }
        self.cells.iter().zip(&open).all(|(c, &o)| c.mine || o)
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
        // The clock stops while paused and does not count paused time.
        let end = self.ended_at.or(self.paused_at).unwrap_or(now);
        GameView {
            state: self.state,
            mines_left: i64::try_from(self.mines).unwrap_or(0) - i64::try_from(flags).unwrap_or(0),
            field: Some(self.field),
            seconds: self.started_at.map_or(0, |s| {
                end.duration_since(s)
                    .saturating_sub(self.paused_total)
                    .as_secs()
            }),
            paused: self.paused_at.is_some(),
        }
    }

    /// Pauses (keys are ignored, the clock stops) or resumes. Only a running game pauses.
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        match (paused, self.paused_at) {
            (true, None) if self.state == GameState::Playing => self.paused_at = Some(now),
            (false, Some(at)) => {
                self.paused_total += now.duration_since(at);
                self.paused_at = None;
            }
            _ => {}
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

    /// The colour of a key at `now` (`None` for keys outside the field). Steady colours are
    /// at full brightness; pulses and fades animate between them.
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
            return Some(HIDDEN);
        };
        if now < at {
            return Some(HIDDEN); // the ripple has not reached it yet
        }
        let settled = number_color(c.adjacent).full_brightness();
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

/// A game on the keyboard: first the fields are offered, and the first key pressed picks one:
/// a key of the main block or the number pad (that press is also the first reveal), or one of
/// [`FULL_FIELD_STARTERS`] for the whole keyboard (that press only picks it).
#[derive(Debug, Clone)]
pub enum Game {
    Choosing {
        main: Box<Minesweeper>,
        numpad: Box<Minesweeper>,
        full: Box<Minesweeper>,
    },
    Playing(Box<Minesweeper>),
}

impl Game {
    /// Offers the fields; `seed` varies the mine layout.
    #[must_use]
    pub fn new(keys: &[LayoutKey], seed: u64) -> Self {
        Self::Choosing {
            main: Box::new(Minesweeper::new(keys, Field::Main, seed)),
            numpad: Box::new(Minesweeper::new(keys, Field::Numpad, seed.rotate_left(17))),
            full: Box::new(Minesweeper::new(keys, Field::Full, seed.rotate_left(34))),
        }
    }

    fn fields(&self) -> impl Iterator<Item = &Minesweeper> {
        let (a, b) = match self {
            Self::Choosing { main, numpad, .. } => (Some(main.as_ref()), Some(numpad.as_ref())),
            Self::Playing(g) => (Some(g.as_ref()), None),
        };
        a.into_iter().chain(b)
    }

    /// While choosing, the whole-keyboard field shows only on its starter keys.
    fn starter(&self, code: KeyCode) -> Option<&Minesweeper> {
        match self {
            Self::Choosing { full, .. } if FULL_FIELD_STARTERS.contains(&code.0) => Some(full),
            _ => None,
        }
    }

    /// The picked field (`None` while choosing).
    #[must_use]
    pub fn field(&self) -> Option<Field> {
        match self {
            Self::Choosing { .. } => None,
            Self::Playing(g) => Some(g.field),
        }
    }

    #[must_use]
    pub fn state(&self) -> GameState {
        match self {
            Self::Choosing { .. } => GameState::Playing,
            Self::Playing(g) => g.state(),
        }
    }

    /// Reveals (or with `flag`, flags) the key's cell, picking the field first if needed.
    /// Returns `true` if anything changed.
    pub fn press(&mut self, code: KeyCode, flag: bool, now: Instant) -> bool {
        // Paused: the player is typing elsewhere; the field must not change.
        if self.is_paused() {
            return false;
        }
        if let Self::Choosing { main, numpad, full } = self {
            // Flags do not pick a field: there is nothing to flag before the first reveal.
            if flag {
                return false;
            }
            let empty = |f| Box::new(Minesweeper::new(&[], f, 1));
            if FULL_FIELD_STARTERS.contains(&code.0) {
                // Picking the whole keyboard is not a move: the next press is the first
                // reveal (so it gets the safe start where the player chooses).
                *self = Self::Playing(std::mem::replace(full, empty(Field::Full)));
                return true;
            }
            let picked = if main.has_key(code) {
                std::mem::replace(main, empty(Field::Main))
            } else if numpad.has_key(code) {
                std::mem::replace(numpad, empty(Field::Numpad))
            } else {
                return false;
            };
            *self = Self::Playing(picked);
        }
        match self {
            Self::Playing(g) if flag => g.toggle_flag(code),
            Self::Playing(g) => g.reveal(code, now),
            Self::Choosing { .. } => false,
        }
    }

    #[must_use]
    pub fn mine_keys(&self) -> Vec<KeyCode> {
        match self {
            Self::Choosing { .. } => Vec::new(),
            Self::Playing(g) => g.mine_keys(),
        }
    }

    #[must_use]
    pub fn color(&self, code: KeyCode, now: Instant) -> Option<Rgb> {
        self.fields()
            .chain(self.starter(code))
            .find_map(|g| g.color(code, now))
    }

    #[must_use]
    pub fn label(&self, code: KeyCode, now: Instant) -> Option<String> {
        self.fields()
            .chain(self.starter(code))
            .find_map(|g| g.label(code, now))
    }

    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.fields().any(|g| g.is_animating(now))
    }

    #[must_use]
    pub fn view(&self, now: Instant) -> GameView {
        match self {
            Self::Choosing { .. } => GameView {
                state: GameState::Playing,
                mines_left: 0,
                field: None,
                seconds: 0,
                paused: false,
            },
            Self::Playing(g) => g.view(now),
        }
    }

    /// Pauses or resumes a picked field (no effect while choosing or once over).
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        if let Self::Playing(g) = self {
            g.set_paused(paused, now);
        }
    }

    #[must_use]
    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Playing(g) if g.paused_at.is_some())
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

/// An unopened key.
const HIDDEN: Rgb = Rgb::WHITE;

fn number_color(n: u8) -> Rgb {
    match n {
        // Opened and empty: off.
        0 => Rgb::new(0, 0, 0),
        1 => Rgb::new(0, 110, 255),
        2 => Rgb::new(0, 210, 60),
        3 => Rgb::new(255, 200, 0),
        4 => Rgb::new(255, 110, 0),
        5 => Rgb::new(255, 0, 0),
        6 => Rgb::new(255, 0, 170),
        7 => Rgb::new(0, 230, 230),
        // Not white: that now means unopened.
        _ => Rgb::new(140, 70, 0),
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
        Minesweeper::new(&map.keys, Field::Main, seed)
    }

    #[test]
    fn the_first_key_pressed_picks_the_field() {
        let map = LedMapping::resolve(&koorui_mk104(), Layout::Auto);
        let now = Instant::now();
        // Both fields are lit while choosing; keys outside both are not.
        let mut g = Game::new(&map.keys, 9);
        assert!(
            g.color(KeyCode("KeyG"), now).is_some() && g.color(KeyCode("Numpad5"), now).is_some()
        );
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
}
