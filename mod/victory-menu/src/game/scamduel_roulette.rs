//! ScamDuel's Roulette: single zero (37 pockets, the European wheel), on a
//! table laid out for a tall phone screen. Put chips on numbers and on the
//! outside bets, then spin: the wheel's pockets run past a marker in their
//! real order and slow to the winner.
//!
//! Pays the usual: a number 36 times the chip (35 to 1 and the chip back),
//! red / black / odd / even / 1-18 / 19-36 twice, a dozen or a column three
//! times; every bet pays back 36 / 37 = 97.3% (`every_bet_pays_back_36_of_37`).

use std::time::Instant;

use super::casino::{self as slots, BETS, GOLD, GREY, Rng, WHITE};
use super::casino_phone::{Draw, H, KX, W};
use super::casino_sound::{self as sound, Snd};
use super::scamduel::{self as duel, GREEN, Keys, PANEL, RED, money};
use crate::overlay::Cmd;

/// The pockets in the order they sit round the wheel.
const WHEEL: [u8; 37] = [0, 32, 15, 19, 4, 21, 2, 25, 17, 34, 6, 27, 13, 36, 11, 30, 8, 23, 10, 5, 24, 16, 33, 1, 20, 14, 31, 9, 22, 18, 29, 7, 28, 12, 35, 3, 26];
const REDS: [u8; 18] = [1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36];
const SPIN_SECS: f32 = 5.0;
const AGAIN_AFTER: f32 = 0.8;

fn is_red(n: u8) -> bool {
    REDS.contains(&n)
}

fn pocket_colour(n: u8) -> [u8; 4] {
    if n == 0 {
        [20, 140, 70, 255]
    } else if is_red(n) {
        [190, 30, 45, 255]
    } else {
        [24, 24, 32, 255]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Number(u8),
    Red,
    Black,
    Even,
    Odd,
    Low,
    High,
    Dozen(u8),
    Column(u8),
}

impl Kind {
    /// Times the chip paid back when `n` comes up (0: lost).
    fn pays(self, n: u8) -> u32 {
        let wins = match self {
            Kind::Number(k) => k == n,
            _ if n == 0 => false,
            Kind::Red => is_red(n),
            Kind::Black => !is_red(n),
            Kind::Even => n % 2 == 0,
            Kind::Odd => n % 2 == 1,
            Kind::Low => n <= 18,
            Kind::High => n >= 19,
            Kind::Dozen(d) => (n - 1) / 12 == d,
            Kind::Column(c) => (n - 1) % 3 == c,
        };
        if !wins {
            0
        } else {
            match self {
                Kind::Number(_) => 36,
                Kind::Dozen(_) | Kind::Column(_) => 3,
                _ => 2,
            }
        }
    }

    fn name(self) -> String {
        match self {
            Kind::Number(n) => format!("{n}"),
            Kind::Red => "Red".into(),
            Kind::Black => "Black".into(),
            Kind::Even => "Even".into(),
            Kind::Odd => "Odd".into(),
            Kind::Low => "1-18".into(),
            Kind::High => "19-36".into(),
            Kind::Dozen(d) => format!("{}-{}", d * 12 + 1, d * 12 + 12),
            Kind::Column(c) => format!("column {}", c + 1),
        }
    }
}

// The table: five columns (dozens, even-money bets, then the numbers' three) by
// fourteen rows (zero, twelve rows of numbers, the column bets).
const COLS: usize = 5;
const ROWS: usize = 14;
const TX: f32 = 34.0;
const TY: f32 = 238.0;
const RH: f32 = 36.0;
const COL_W: [f32; COLS] = [66.0, 74.0, 104.0, 104.0, 104.0];
const GAP: f32 = 2.0;

/// The bet under the table cell (column, row), if any.
fn kind_at(c: usize, r: usize) -> Option<Kind> {
    match (c, r) {
        (2..=4, 0) => Some(Kind::Number(0)),
        (2..=4, 13) => Some(Kind::Column((c - 2) as u8)),
        (2..=4, 1..=12) => Some(Kind::Number(((r - 1) * 3 + (c - 2) + 1) as u8)),
        (0, 1..=12) => Some(Kind::Dozen(((r - 1) / 4) as u8)),
        (1, 1..=12) => Some([Kind::Low, Kind::Even, Kind::Red, Kind::Black, Kind::Odd, Kind::High][(r - 1) / 2]),
        _ => None,
    }
}

/// The box a bet covers on the table: x, y, w, h.
fn rect_of(kind: Kind) -> (f32, f32, f32, f32) {
    let x_of = |c: usize| TX + COL_W[..c].iter().sum::<f32>() + c as f32 * GAP;
    let y_of = |r: usize| TY + r as f32 * (RH + GAP);
    let span = |r0: usize, rows: usize| (y_of(r0), rows as f32 * (RH + GAP) - GAP);
    match kind {
        Kind::Number(0) => {
            let (y, h) = span(0, 1);
            (x_of(2), y, COL_W[2] * 3.0 + GAP * 2.0, h)
        }
        Kind::Number(n) => {
            let i = (n - 1) as usize;
            let (y, h) = span(1 + i / 3, 1);
            (x_of(2 + i % 3), y, COL_W[2], h)
        }
        Kind::Column(c) => {
            let (y, h) = span(13, 1);
            (x_of(2 + c as usize), y, COL_W[2], h)
        }
        Kind::Dozen(d) => {
            let (y, h) = span(1 + d as usize * 4, 4);
            (x_of(0), y, COL_W[0], h)
        }
        k => {
            let i = [Kind::Low, Kind::Even, Kind::Red, Kind::Black, Kind::Odd, Kind::High].iter().position(|&o| o == k).unwrap_or(0);
            let (y, h) = span(1 + i * 2, 2);
            (x_of(1), y, COL_W[1], h)
        }
    }
}

fn short(v: u32) -> String {
    if v >= 1000 && v % 1000 == 0 { format!("{}K", v / 1000) } else if v >= 1000 { format!("{:.1}K", f64::from(v) / 1000.0) } else { format!("{v}") }
}

struct Spin {
    started: Instant,
    from: f32,
    to: f32,
    result: u8,
    ticket: super::scamduel::Ticket,
    total: u32,
    hops: i64,
    roll: u32,
}

pub(super) struct Roulette {
    pub(super) chip_i: usize,
    cursor: (usize, usize),
    bets: Vec<(Kind, u32)>,
    spin: Option<Spin>,
    /// Where the strip rests (in pockets), the last results (newest first), and when the last one landed.
    pos: f32,
    history: Vec<u8>,
    landed: Option<(u8, Instant, u32)>,
    message: String,
    message_colour: [u8; 4],
    pub(super) spins: u32,
}

impl Roulette {
    pub(super) fn new() -> Roulette {
        Roulette {
            chip_i: 2,
            cursor: (4, 5),
            bets: Vec::new(),
            spin: None,
            pos: 0.0,
            history: Vec::new(),
            landed: None,
            message: "Spread your chips (A), spin (X)".into(),
            message_colour: GREY,
            spins: 0,
        }
    }

    fn total(&self) -> u32 {
        self.bets.iter().map(|b| b.1).sum()
    }

    pub(super) fn busy(&self) -> bool {
        self.spin.is_some()
    }

    /// One tick on screen; answers true to go back to the lobby.
    pub(super) fn input(&mut self, k: &Keys, rng: &mut Rng, cash: &mut Option<i64>) -> bool {
        if k.b {
            if self.busy() {
                self.message = "Hold your balls, it's spinning".into();
                self.message_colour = GREY;
                sound::play(Snd::Denied, 0.45, 0.0);
                return false;
            }
            sound::play(Snd::UiBack, 0.5, 0.0);
            return true;
        }
        // Moving round the table (rows 0 and 13 have only the numbers' columns).
        let (c, r) = self.cursor;
        let mut to = (c, r);
        if k.up && r > 0 {
            to.1 = r - 1;
        }
        if k.down && r < ROWS - 1 {
            to.1 = r + 1;
        }
        if k.left && c > 0 {
            to.0 = c - 1;
        }
        if k.right && c < COLS - 1 {
            to.0 = c + 1;
        }
        if (to.1 == 0 || to.1 == ROWS - 1) && to.0 < 2 {
            to.0 = if k.left { c } else { 2 };
        }
        if to != self.cursor && kind_at(to.0, to.1).is_some() {
            self.cursor = to;
            sound::play(Snd::UiMove, 0.4, (to.0 as f32 - 2.0) / 3.0);
        }
        if self.busy() {
            return false;
        }
        duel::bet_keys(k, &mut self.chip_i, false, false);
        if k.a
            && let Some(kind) = kind_at(self.cursor.0, self.cursor.1)
        {
            let chip = BETS[self.chip_i];
            if cash.is_some_and(|c| i64::from(self.total() + chip) > c) {
                self.message = "Can't afford that chip, hun".into();
                self.message_colour = RED;
                sound::play(Snd::Denied, 0.5, 0.0);
            } else {
                match self.bets.iter_mut().find(|b| b.0 == kind) {
                    Some(b) => b.1 += chip,
                    None => self.bets.push((kind, chip)),
                }
                self.message = format!("{} on {}", money(f64::from(chip)), kind.name());
                self.message_colour = WHITE;
                sound::play(Snd::Chip, 0.6, 0.0);
            }
        }
        if k.y && !self.bets.is_empty() {
            self.bets.clear();
            self.message = "Table wiped clean".into();
            self.message_colour = GREY;
            sound::play(Snd::UiBack, 0.5, 0.0);
        }
        let again = self.landed.is_none_or(|l| l.1.elapsed().as_secs_f32() >= AGAIN_AFTER);
        if k.x && again {
            let total = self.total();
            if total == 0 {
                self.message = "Put something on it first (A)".into();
                self.message_colour = GREY;
                sound::play(Snd::Denied, 0.45, 0.0);
            } else {
                match duel::open_bet(total, None, "roulette", cash) {
                    Ok(ticket) => {
                        let result = WHEEL[rng.below(37) as usize];
                        let at = WHEEL.iter().position(|&n| n == result).unwrap_or(0) as f32;
                        // Four to five turns of the wheel, ending on the winner.
                        let base = self.pos.floor() - self.pos.floor().rem_euclid(37.0);
                        let to = base + 37.0 * (4.0 + rng.below(2) as f32) + at;
                        let roll = sound::play_loop(Snd::WheelLoop, 0.4, 0.0);
                        self.spin = Some(Spin { started: Instant::now(), from: self.pos, to, result, ticket, total, hops: self.pos.floor() as i64, roll });
                        self.spins += 1;
                        self.message.clear();
                        self.landed = None;
                        slots::log(&format!("scamduel roulette: spin {} with {total} on {} bets", self.spins, self.bets.len()));
                    }
                    Err(e) => {
                        self.message = e;
                        self.message_colour = RED;
                    }
                }
            }
        }
        false
    }

    /// Where the strip is `t` seconds into a spin: fast, then slowing to the winner.
    fn strip_at(s: &Spin, t: f32) -> f32 {
        let f = (t / SPIN_SECS).clamp(0.0, 1.0);
        s.from + (s.to - s.from) * (1.0 - (1.0 - f).powi(3))
    }

    /// Every tick, on screen or not: the ball runs and lands, and wins pay.
    pub(super) fn tick(&mut self, on_screen: bool, cash: &mut Option<i64>) {
        let Some(s) = &mut self.spin else { return };
        let t = s.started.elapsed().as_secs_f32();
        let p = Self::strip_at(s, t);
        let hop = p.floor() as i64;
        if hop != s.hops {
            s.hops = hop;
            let slow = 1.0 - (t / SPIN_SECS).min(1.0);
            if on_screen && (slow < 0.55 || hop % 3 == 0) {
                sound::play_at(Snd::BallHop, 0.18 + 0.3 * (1.0 - slow), 0.0, 0.9 + slow * 0.4);
            }
        }
        sound::tune(s.roll, if on_screen { 0.4 * (1.0 - t / SPIN_SECS).max(0.0) } else { 0.0 }, 0.8 + 0.4 * (1.0 - t / SPIN_SECS).max(0.0));
        self.pos = p;
        if t < SPIN_SECS + 0.1 {
            return;
        }
        let s = self.spin.take().unwrap();
        sound::stop(s.roll);
        self.pos = s.to;
        let n = s.result;
        let win: u32 = self.bets.iter().map(|&(k, v)| k.pays(n) * v).sum();
        self.history.insert(0, n);
        self.history.truncate(9);
        let colour = if n == 0 { "GREEN" } else if is_red(n) { "RED" } else { "BLACK" };
        slots::log(&format!("scamduel roulette: {n} {colour}, staked {}, wins {win}", s.total));
        if duel::stake_failed(s.ticket.id) {
            duel::settle(s.ticket, 0, String::new(), cash);
            self.message = "Bet bounced. Like your checks.".into();
            self.message_colour = RED;
            self.landed = Some((n, Instant::now(), 0));
            return;
        }
        let full = win;
        let win = duel::settle(s.ticket, full, format!("roulette {n} on {} staked", s.total), cash);
        self.landed = Some((n, Instant::now(), win));
        if on_screen {
            sound::play(Snd::BallHop, 0.6, 0.0);
        }
        if win > 0 && win <= s.total {
            // Something back, but not a profit: no fanfare.
            self.message = format!("{n} {colour}  +{}  Still down, babe", money(f64::from(win)));
            self.message_colour = GREY;
        } else if win > 0 {
            self.message = if win < full {
                format!("{n} {colour}  +{}  Max win, hun", money(f64::from(win)))
            } else {
                super::scamduel::quip(&["{}  Score!", "{}  Lady Luck likes you", "{}  Get you, high roller"], &format!("{n} {colour}  +{}", money(f64::from(win))))
            };
            self.message_colour = GOLD;
            // 2x and up: ScamDuel's own show (`scamduel_fx`) plays the jingle.
            if on_screen && win < s.total * 2 {
                sound::play(Snd::WinSmall, 0.7, 0.0);
            }
        } else {
            self.message = super::scamduel::quip(&["{}  House says thanks", "{}  Not your night, babe", "{}  Rejected"], &format!("{n} {colour}"));
            self.message_colour = GREY;
        }
    }

    pub(super) fn cmds(&self, cash: Option<i64>, pad: bool, open: f32, pulse: f32) -> Vec<Cmd> {
        let mut d = Draw { cmds: Vec::with_capacity(400), a: 1.0 };
        d.rect(0.0, 0.0, W as f32, H as f32, [6, 8, 16, 255]);
        d.a = open;
        duel::top_bar(&mut d, "ROULETTE", cash);
        let mid = W as f32 / 2.0;
        // The wheel as a strip of pockets running past the marker.
        let (sy, sh, pw) = (132.0, 62.0, 60.0);
        d.rect(0.0, sy - 4.0, W as f32, sh + 8.0, [60, 34, 14, 255]);
        let base = self.pos.floor() as i64;
        for i in base - 6..=base + 6 {
            let n = WHEEL[i.rem_euclid(37) as usize];
            let x = mid + (i as f32 - self.pos) * pw - pw / 2.0;
            d.rect(x + 1.0, sy, pw - 2.0, sh, pocket_colour(n));
            let s = format!("{n}");
            let tw = slots::est(&s, 26.0, true);
            d.bold(x + (pw - tw) / 2.0, sy + 15.0, s, 26.0, WHITE);
        }
        // Darker toward the ends, the marker in the middle, the ball over it.
        for k in 0..6 {
            let a = 0.6 - k as f32 * 0.1;
            d.rect(k as f32 * 12.0, sy, 12.0, sh, [6, 8, 16, (a * 255.0) as u8]);
            d.rect(W as f32 - (k + 1) as f32 * 12.0, sy, 12.0, sh, [6, 8, 16, (a * 255.0) as u8]);
        }
        d.rect(mid - pw / 2.0 - 3.0, sy - 4.0, 3.0, sh + 8.0, GOLD);
        d.rect(mid + pw / 2.0, sy - 4.0, 3.0, sh + 8.0, GOLD);
        let bounce = match &self.spin {
            Some(s) => {
                let t = s.started.elapsed().as_secs_f32();
                let left = (1.0 - t / SPIN_SECS).max(0.0);
                (t * 11.0).sin().abs() * 16.0 * left
            }
            None => 0.0,
        };
        let ball = 16.0;
        d.image(mid - ball / 2.0 * KX, sy - 2.0 - ball - bounce, ball * KX, ball, slots::SP_PEG, 1.0, [0.0; 4]);
        // The number that came up pops out of the strip for a moment.
        if let Some((n, at, _)) = self.landed
            && self.spin.is_none()
        {
            let e = at.elapsed().as_secs_f32();
            if e < 1.6 {
                let k = 1.0 + 0.5 * (1.0 - e / 0.25).max(0.0);
                let a = ((1.6 - e) / 0.3).min(1.0);
                let (bw, bh) = (pw * 1.35 * k, sh * 1.25 * k);
                let gs = 150.0 * k;
                d.image(mid - gs / 2.0 * KX, sy + sh / 2.0 - gs / 2.0, gs * KX, gs, slots::SP_GLOW, 0.8 * a, [0.0; 4]);
                d.rect(mid - bw / 2.0 - 3.0, sy + sh / 2.0 - bh / 2.0 - 3.0, bw + 6.0, bh + 6.0, slots::fade(GOLD, a));
                d.rect(mid - bw / 2.0, sy + sh / 2.0 - bh / 2.0, bw, bh, slots::fade(pocket_colour(n), a));
                let s = format!("{n}");
                let size = 34.0 * k;
                let tw = slots::est(&s, size, true);
                d.bold(mid - tw / 2.0, sy + sh / 2.0 - size * 0.62, s, size, slots::fade(WHITE, a));
            }
        }
        // Recent numbers.
        let mut hx = 34.0;
        for &n in &self.history {
            let s = format!("{n}");
            d.rect(hx, 204.0, 36.0, 24.0, pocket_colour(n));
            let tw = slots::est(&s, 15.0, true);
            d.bold(hx + (36.0 - tw) / 2.0, 207.0, s, 15.0, WHITE);
            hx += 40.0;
        }
        // The table.
        let landed = self.landed.map(|l| l.0);
        for r in 0..ROWS {
            for c in 0..COLS {
                let Some(kind) = kind_at(c, r) else { continue };
                // Draw each bet once, at its first cell.
                let first = (0..=r).flat_map(|rr| (0..COLS).map(move |cc| (cc, rr))).find(|&(cc, rr)| kind_at(cc, rr) == Some(kind));
                if first != Some((c, r)) {
                    continue;
                }
                let (x, y, w, h) = rect_of(kind);
                let (bg, label, size) = match kind {
                    Kind::Number(n) => (pocket_colour(n), format!("{n}"), 22.0),
                    Kind::Red => ([150, 25, 38, 255], "RED".into(), 15.0),
                    Kind::Black => ([20, 20, 26, 255], "BLACK".into(), 15.0),
                    Kind::Column(_) => (PANEL, "2:1".into(), 17.0),
                    k => (PANEL, k.name().to_uppercase(), 15.0),
                };
                let won = landed.is_some_and(|n| kind.pays(n) > 0);
                if won {
                    let a = 0.55 + 0.45 * pulse;
                    d.rect(x - 2.0, y - 2.0, w + 4.0, h + 4.0, slots::fade(GOLD, a));
                }
                d.rect(x, y, w, h, bg);
                let tw = slots::est(&label, size, true);
                d.bold(x + (w - tw) / 2.0, y + (h - size * 1.25) / 2.0, label, size, if won { GOLD } else { WHITE });
            }
        }
        // Chips on their bets. Just after a spin, the winners glow and a copy flies off to the
        // balance; the losers go dim for a moment (they stay down for the next spin).
        let since = self.landed.filter(|_| self.spin.is_none()).map(|(n, at, _)| (n, at.elapsed().as_secs_f32()));
        for &(kind, v) in &self.bets {
            let (x, y, w, _) = rect_of(kind);
            // On the cell's top-right corner, clear of its label.
            let cs = 28.0;
            let (cx, cy) = (x + w - cs * KX * 0.75, y - cs * 0.3);
            let mut alpha = 1.0;
            if let Some((n, e)) = since
                && e < 1.4
            {
                if kind.pays(n) > 0 {
                    let gs = 60.0;
                    d.image(cx + cs * KX / 2.0 - gs / 2.0 * KX, cy + cs / 2.0 - gs / 2.0, gs * KX, gs, slots::SP_GLOW, 1.0 - e / 1.4, [0.0; 4]);
                    let f = ((e - 0.25) / 0.7).clamp(0.0, 1.0);
                    if f > 0.0 && f < 1.0 {
                        let ease = f * f * (3.0 - 2.0 * f);
                        let (fx, fy) = (cx + (440.0 - cx) * ease, cy + (40.0 - cy) * ease - 80.0 * (1.0 - (2.0 * f - 1.0).powi(2)));
                        let s2 = cs * (1.0 - 0.4 * f);
                        d.image(fx, fy, s2 * KX, s2, slots::SP_CHIP, 1.0 - f * 0.5, [0.0; 4]);
                    }
                } else {
                    alpha = 0.3 + 0.7 * ((e - 0.9) / 0.5).clamp(0.0, 1.0);
                }
            }
            d.image(cx, cy, cs * KX, cs, slots::SP_CHIP, alpha, [0.0; 4]);
            let s = short(v);
            let size = if s.len() > 3 { 10.0 } else { 12.0 };
            let tw = slots::est(&s, size, true);
            d.bold(cx + (cs * KX - tw) / 2.0, cy + (cs - size * 1.25) / 2.0, s, size, [40, 25, 0, 255]);
        }
        // The cursor.
        if let Some(kind) = kind_at(self.cursor.0, self.cursor.1) {
            let (x, y, w, h) = rect_of(kind);
            let c = if self.busy() { slots::fade(GREEN, 0.4) } else { GREEN };
            d.rect(x - 3.0, y - 3.0, w + 6.0, 3.0, c);
            d.rect(x - 3.0, y + h, w + 6.0, 3.0, c);
            d.rect(x - 3.0, y, 3.0, h, c);
            d.rect(x + w, y, 3.0, h, c);
        }
        // Meters.
        let my = TY + ROWS as f32 * (RH + GAP) + 8.0;
        let third = (W as f32 - 60.0 - 24.0) / 3.0;
        duel::meter(&mut d, 30.0, my, third, "CHIP", &money(f64::from(BETS[self.chip_i])), WHITE);
        duel::meter(&mut d, 30.0 + third + 12.0, my, third, "BETS", &money(f64::from(self.total())), WHITE);
        if self.total() > 0 {
            let held = self.spin.as_ref().map(|s| s.ticket.max_win);
            duel::max_tag(&mut d, 30.0 + third + 12.0, my, third, self.total(), cash, held, true);
        }
        let (wl, wc) = match self.landed {
            Some((_, _, w)) if w > self.total() => (money(f64::from(w)), GOLD),
            Some((_, _, w)) if w > 0 => (money(f64::from(w)), WHITE),
            _ => ("-".into(), WHITE),
        };
        duel::meter(&mut d, 30.0 + 2.0 * (third + 12.0), my, third, "WIN", &wl, wc);
        if !self.message.is_empty() {
            d.centred(mid, my + 84.0, &self.message, 22.0, self.message_colour);
        }
        if pad {
            duel::controls(
                &mut d,
                &[(&[(slots::SP_A, 1.0)], "Place"), (&[(slots::SP_X, 1.0)], "Spin"), (&[(slots::SP_Y, 1.0)], "Clear"), (&[(slots::SP_LB, 1.5), (slots::SP_RB, 1.5)], "Chip"), (&[(slots::SP_B, 1.0)], "Back")],
            );
        } else {
            duel::controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], "Chip"), (&[(slots::SP_KEYCAP, 1.0)], "Space Spin"), (&[(slots::SP_KEYCAP, 1.0)], "Del Clear")]);
        }
        d.cmds
    }

    /// The app is going away: a spin still running finishes and pays by itself (`tick`).
    pub(super) fn leave(&mut self) {}

    #[cfg(test)]
    pub(super) fn preview(&mut self, spinning: bool) {
        self.bets = vec![(Kind::Number(17), 100), (Kind::Red, 250), (Kind::Dozen(1), 1000), (Kind::Column(2), 50), (Kind::Number(0), 25)];
        self.history = vec![17, 0, 32, 5, 26, 11, 3];
        self.cursor = (3, 6);
        if spinning {
            self.spin = Some(Spin { started: Instant::now() - std::time::Duration::from_secs_f32(2.0), from: 0.0, to: 200.0, result: 17, ticket: super::scamduel::Ticket::default(), total: 1425, hops: 0, roll: 0 });
            self.pos = Self::strip_at(self.spin.as_ref().unwrap(), 2.0);
        } else {
            self.pos = WHEEL.iter().position(|&n| n == 17).unwrap() as f32;
            self.landed = Some((17, Instant::now(), 100 * 36 + 1000 * 3));
            self.message = "17 BLACK  +$6,600  Lady Luck likes you".into();
            self.message_colour = GOLD;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bet_pays_back_36_of_37() {
        let mut kinds: Vec<Kind> = (0..=36).map(Kind::Number).collect();
        kinds.extend([Kind::Red, Kind::Black, Kind::Even, Kind::Odd, Kind::Low, Kind::High]);
        kinds.extend((0..3).map(Kind::Dozen));
        kinds.extend((0..3).map(Kind::Column));
        for k in kinds {
            let back: u32 = WHEEL.iter().map(|&n| k.pays(n)).sum();
            assert_eq!(back, 36, "{k:?}");
        }
    }

    #[test]
    fn the_table_holds_every_bet_once_and_the_wheel_every_number() {
        let mut seen = Vec::new();
        for r in 0..ROWS {
            for c in 0..COLS {
                if let Some(k) = kind_at(c, r)
                    && !seen.contains(&k)
                {
                    seen.push(k);
                }
            }
        }
        assert_eq!(seen.len(), 37 + 6 + 3 + 3);
        let mut w = WHEEL.to_vec();
        w.sort();
        assert_eq!(w, (0..=36).collect::<Vec<u8>>());
        assert_eq!(REDS.len(), 18);
    }
}
