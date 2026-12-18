//! ScamDuel's Mines: a 5 x 5 board with some mines hidden in it. Pick how many
//! (more mines, faster climb), bet, then turn tiles: each gem raises the
//! pay-out, a mine loses the bet. Cash out any time after the first gem.
//!
//! The pay-out after `k` gems with `m` mines is 99% of the fair odds of
//! surviving that long: 0.99 x C(25, k) / C(25 - m, k)
//! (`the_mines_pay_back_99`).

use std::time::Instant;

use super::casino::{self as slots, BETS, GOLD, GREY, Rng, WHITE};
use super::casino_phone::{Draw, H, KX, W};
use super::casino_sound::{self as sound, Snd};
use super::scamduel::{self as duel, GREEN, Keys, PANEL, PANEL_HI, RED, money};
use crate::overlay::Cmd;

const TILES: usize = 25;
const COUNTS: [u32; 6] = [1, 3, 5, 8, 12, 24];
/// Seconds after a round ends before A starts the next (no accidental re-bet).
const AGAIN_AFTER: f32 = 1.0;

/// The pay-out multiplier after `gems` safe tiles with `mines` mines.
pub(super) fn payout(mines: u32, gems: u32) -> f64 {
    let mut m = 0.99;
    for i in 0..gems {
        m *= f64::from(TILES as u32 - i) / f64::from(TILES as u32 - mines - i);
    }
    (m * 100.0).floor() / 100.0
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Setup,
    Playing,
    Over { won: bool, at: Instant },
}

pub(super) struct Mines {
    pub(super) bet_i: usize,
    count_i: usize,
    cursor: usize,
    phase: Phase,
    mines: u32,
    revealed: u32,
    /// When each tile turned (for its pop), and the mine that went off.
    turned: [Option<Instant>; TILES],
    hit: Option<usize>,
    bet: u32,
    ticket: duel::Ticket,
    message: String,
    message_colour: [u8; 4],
    pub(super) rounds: u32,
}

impl Mines {
    pub(super) fn new() -> Mines {
        Mines {
            bet_i: 3,
            count_i: 1,
            cursor: 12,
            phase: Phase::Setup,
            mines: 0,
            revealed: 0,
            turned: [None; TILES],
            hit: None,
            bet: 0,
            ticket: duel::Ticket::default(),
            message: "Pick your poison, then bet (A)".into(),
            message_colour: GREY,
            rounds: 0,
        }
    }

    fn count(&self) -> u32 {
        COUNTS[self.count_i]
    }

    fn gems(&self) -> u32 {
        self.revealed.count_ones()
    }

    fn cash_out(&mut self, why: &str, cash: &mut Option<i64>) {
        if self.phase != Phase::Playing || self.gems() == 0 {
            return;
        }
        let m = payout(self.count(), self.gems());
        self.end(true);
        if duel::stake_failed(self.ticket.id) {
            duel::settle(self.ticket, 0, String::new(), cash);
            self.message = "Bet bounced. Like your checks.".into();
            self.message_colour = RED;
            return;
        }
        let win = duel::settle(self.ticket, (f64::from(self.bet) * m).floor() as u32, format!("mines cash out {m:.2}x on {} ({why})", self.bet), cash);
        self.message = super::scamduel::quip(&["Quit while you're ahead {}", "Pulled out clean {}", "Took the money and ran {}"], &format!("{m:.2}x +{}", money(f64::from(win))));
        self.message_colour = GOLD;
        sound::play(Snd::CashOut, 0.75, 0.0);
        if m >= 10.0 {
            sound::play(Snd::WinBig, 0.6, 0.0);
        }
        slots::log(&format!("scamduel mines: cashed out {m:.2}x after {} gems ({why})", self.gems()));
    }

    fn end(&mut self, won: bool) {
        self.phase = Phase::Over { won, at: Instant::now() };
        // The rest of the board shows itself, one after another.
        let now = Instant::now();
        let mut k = 0u32;
        for i in 0..TILES {
            if self.turned[i].is_none() {
                self.turned[i] = Some(now + std::time::Duration::from_millis(u64::from(k) * 18));
                k += 1;
            }
        }
    }

    /// The app is going away: cash out what's won, or hand the bet back before any gem.
    pub(super) fn leave(&mut self, cash: &mut Option<i64>) {
        if self.phase != Phase::Playing {
            return;
        }
        if self.gems() > 0 {
            self.cash_out("left the app", cash);
        } else {
            self.cancel(cash);
        }
    }

    fn cancel(&mut self, cash: &mut Option<i64>) {
        self.phase = Phase::Setup;
        self.turned = [None; TILES];
        if !duel::stake_failed(self.ticket.id) {
            duel::settle(self.ticket, self.bet, format!("mines bet {} handed back (no tile turned)", self.bet), cash);
        } else {
            duel::settle(self.ticket, 0, String::new(), cash);
        }
        self.message = "Chickened out. Bet returned.".into();
        self.message_colour = GREY;
        slots::log("scamduel mines: round called off before a tile, bet handed back");
    }

    /// One tick on screen; answers true to go back to the lobby.
    pub(super) fn input(&mut self, k: &Keys, rng: &mut Rng, cash: &mut Option<i64>) -> bool {
        match self.phase {
            Phase::Playing => {
                if k.b {
                    if self.gems() == 0 {
                        self.cancel(cash);
                        sound::play(Snd::UiBack, 0.5, 0.0);
                    } else {
                        self.message = "Cash out first (X), tiger".into();
                        self.message_colour = RED;
                        sound::play(Snd::Denied, 0.5, 0.0);
                        slots::log("scamduel mines: back refused while at stake");
                    }
                    return false;
                }
                let (r, c) = (self.cursor / 5, self.cursor % 5);
                let moved = if k.up && r > 0 {
                    Some(self.cursor - 5)
                } else if k.down && r < 4 {
                    Some(self.cursor + 5)
                } else if k.left && c > 0 {
                    Some(self.cursor - 1)
                } else if k.right && c < 4 {
                    Some(self.cursor + 1)
                } else {
                    None
                };
                if let Some(to) = moved {
                    self.cursor = to;
                    sound::play(Snd::UiMove, 0.45, (c as f32 - 2.0) / 3.0);
                }
                if k.x {
                    if self.gems() == 0 {
                        self.message = "Poke something first".into();
                        self.message_colour = GREY;
                        sound::play(Snd::Denied, 0.45, 0.0);
                    } else {
                        self.cash_out("pressed", cash);
                    }
                }
                if k.a && self.revealed & (1 << self.cursor) == 0 {
                    let t = self.cursor;
                    self.turned[t] = Some(Instant::now());
                    let pan = (c as f32 - 2.0) / 3.0;
                    sound::play(Snd::Tile, 0.5, pan);
                    if self.mines & (1 << t) != 0 {
                        self.hit = Some(t);
                        self.end(false);
                        self.message = super::scamduel::quip(&["Poked the wrong hole. -{}", "Kaboom, sweetheart. -{}", "That one bites back. -{}"], &money(f64::from(self.bet)));
                        self.message_colour = RED;
                        duel::settle(self.ticket, 0, String::new(), cash);
                        sound::play(Snd::RocketBoom, 0.8, pan);
                        slots::log(&format!("scamduel mines: mine at tile {t} after {} gems", self.gems()));
                    } else {
                        self.revealed |= 1 << t;
                        let g = self.gems();
                        sound::play_at(Snd::Gem, 0.55, pan, (1.0 + g as f32 * 0.045).min(1.8));
                        self.message = super::scamduel::quip(&["{}  Keep poking?", "{}  Don't get greedy", "{}  Feeling lucky?"], &format!("{:.2}x", payout(self.count(), g)));
                        self.message_colour = GREEN;
                        if g == TILES as u32 - self.count() {
                            // Every gem found: the board pays out by itself.
                            self.cash_out("cleared the board", cash);
                        } else if f64::from(self.bet) * payout(self.count(), g) >= f64::from(self.ticket.max_win) {
                            // The bet's max win (stated when it was placed): it pays out by itself.
                            let max = self.ticket.max_win;
                            self.cash_out("reached the max win", cash);
                            self.message = format!("Max win reached. Cashed out  +{}", money(f64::from(max)));
                        }
                    }
                }
            }
            Phase::Setup | Phase::Over { .. } => {
                if k.b {
                    sound::play(Snd::UiBack, 0.5, 0.0);
                    return true;
                }
                duel::bet_keys(k, &mut self.bet_i, k.down, k.up);
                if k.left || k.right {
                    let to = if k.right { (self.count_i + 1).min(COUNTS.len() - 1) } else { self.count_i.saturating_sub(1) };
                    if to != self.count_i {
                        self.count_i = to;
                        sound::play(Snd::UiMove, 0.5, 0.0);
                    } else {
                        sound::play(Snd::Denied, 0.4, 0.0);
                    }
                }
                let ready = match self.phase {
                    Phase::Over { at, .. } => at.elapsed().as_secs_f32() >= AGAIN_AFTER,
                    _ => true,
                };
                if k.a && ready {
                    let bet = BETS[self.bet_i];
                    match duel::open_bet(bet, None, "mines", cash) {
                        Ok(ticket) => {
                            let mut mines = 0u32;
                            while mines.count_ones() < self.count() {
                                mines |= 1 << rng.below(TILES as u32);
                            }
                            self.mines = mines;
                            self.revealed = 0;
                            self.turned = [None; TILES];
                            self.hit = None;
                            self.bet = bet;
                            self.ticket = ticket;
                            self.phase = Phase::Playing;
                            self.rounds += 1;
                            self.message = "Start poking (A)".into();
                            self.message_colour = WHITE;
                            sound::play(Snd::Chip, 0.6, 0.0);
                            slots::log(&format!("scamduel mines: round {} with {} mines, bet {bet}", self.rounds, self.count()));
                        }
                        Err(e) => {
                            self.message = e;
                            self.message_colour = RED;
                        }
                    }
                }
            }
        }
        false
    }

    pub(super) fn cmds(&self, cash: Option<i64>, pad: bool, open: f32) -> Vec<Cmd> {
        let mut d = Draw { cmds: Vec::with_capacity(300), a: 1.0 };
        d.rect(0.0, 0.0, W as f32, H as f32, [6, 8, 16, 255]);
        d.a = open;
        duel::top_bar(&mut d, "MINES", cash);
        let mid = W as f32 / 2.0;
        // The mine count: ◀ n ▶, live only between rounds.
        let setup = self.phase != Phase::Playing;
        let label = format!("{} {}", self.count(), if self.count() == 1 { "mine" } else { "mines" });
        d.rect(30.0, 140.0, W as f32 - 60.0, 48.0, PANEL);
        let tw = slots::est(&label, 24.0, true);
        d.bold(mid - tw / 2.0, 150.0, label, 24.0, if setup { WHITE } else { GREY });
        if setup {
            d.image(44.0, 146.0, 36.0 * KX, 36.0, slots::SP_DPAD_LEFT, 1.0, [0.0; 4]);
            d.image(W as f32 - 44.0 - 36.0 * KX, 146.0, 36.0 * KX, 36.0, slots::SP_DPAD_RIGHT, 1.0, [0.0; 4]);
        }
        // The board.
        let (tw, th, gap) = (76.0, 85.0, 10.0);
        let x0 = (W as f32 - (5.0 * tw + 4.0 * gap)) / 2.0;
        let y0 = 210.0;
        let shake = match self.phase {
            Phase::Over { won: false, at } => {
                let e = at.elapsed().as_secs_f32();
                if e < 0.45 { (1.0 - e / 0.45) * 6.0 * (e * 95.0).sin() } else { 0.0 }
            }
            _ => 0.0,
        };
        for i in 0..TILES {
            let x = x0 + (i % 5) as f32 * (tw + gap) + shake;
            let y = y0 + (i / 5) as f32 * (th + gap);
            // (Tiles shown at the end each have their moment, a little after the last.)
            let turned = self.turned[i].filter(|t| Instant::now() >= *t);
            let mine = self.mines & (1 << i) != 0;
            let picked = self.revealed & (1 << i) != 0 || self.hit == Some(i);
            let hot = self.phase == Phase::Playing && self.cursor == i;
            if hot {
                d.rect(x - 4.0, y - 4.0, tw + 8.0, th + 8.0, GREEN);
            }
            match turned {
                None => {
                    d.rect(x, y, tw, th, if hot { [52, 64, 104, 255] } else { PANEL_HI });
                    d.rect(x, y, tw, 5.0, [70, 84, 130, 255]);
                    d.rect(x, y + th - 6.0, tw, 6.0, [20, 24, 42, 255]);
                }
                Some(t) => {
                    let e = t.elapsed().as_secs_f32();
                    let pop = if picked { 1.0 + 0.25 * (1.0 - (e / 0.15).min(1.0)) * (e < 0.15) as u8 as f32 } else { 1.0 };
                    let base = if self.hit == Some(i) { [120, 25, 35, 255] } else { [14, 17, 32, 255] };
                    d.rect(x, y, tw, th, base);
                    let alpha = if picked { 1.0 } else { 0.35 };
                    let s = 62.0 * pop.min(1.25) * (e / 0.12).clamp(0.3, 1.0);
                    let sprite = if mine { slots::SP_MINE } else { slots::SP_GEM };
                    d.image(x + (tw - s * KX) / 2.0, y + (th - s) / 2.0, s * KX, s, sprite, alpha, [0.0; 4]);
                }
            }
        }
        // A mine: the board flashes red.
        if let Phase::Over { won: false, at } = self.phase {
            let e = at.elapsed().as_secs_f32();
            if e < 0.4 {
                d.rect(x0 - 12.0, y0 - 12.0, 5.0 * tw + 4.0 * gap + 24.0, 5.0 * (th + gap) + 14.0, [255, 40, 60, (110.0 * (1.0 - e / 0.4)) as u8]);
            }
        }
        // Meters: the bet, and what cashing out pays now (or the next gem's, before the first).
        let my = y0 + 5.0 * (th + gap) + 12.0;
        let hw = (W as f32 - 60.0 - 12.0) / 2.0;
        let bet = if self.phase == Phase::Setup { BETS[self.bet_i] } else { self.bet };
        duel::meter(&mut d, 30.0, my, hw, "BET", &money(f64::from(bet)), WHITE);
        let held = (self.phase == Phase::Playing).then_some(self.ticket.max_win);
        duel::max_tag(&mut d, 30.0, my, hw, BETS[self.bet_i], cash, held, false);
        let g = self.gems();
        let (label, value, colour) = match self.phase {
            Phase::Playing if g > 0 => {
                let m = payout(self.count(), g);
                ("CASH OUT", format!("{} ({m:.2}x)", money(f64::from(bet) * m)), GREEN)
            }
            _ => {
                let m = payout(self.count(), 1);
                ("FIRST GEM", format!("{m:.2}x"), WHITE)
            }
        };
        // The cash-out glows, brighter and quicker the more it's worth: the "do I stop?" itch.
        if self.phase == Phase::Playing && g > 0 {
            let m = payout(self.count(), g);
            let k = ((m.ln() / 10f64.ln()) as f32).clamp(0.15, 1.0);
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f32();
            let p = 0.5 + 0.5 * (secs * (3.0 + 6.0 * k)).sin();
            let (gx, gw) = (30.0 + hw + 12.0, hw);
            for j in 0..5 {
                let o = 2.0 + j as f32 * 3.0;
                d.rect(gx - o, my - o, gw + 2.0 * o, 76.0 + 2.0 * o, slots::fade(duel::GREEN, k * (0.25 + 0.2 * p) * (1.0 - j as f32 / 5.0)));
            }
        }
        duel::meter(&mut d, 30.0 + hw + 12.0, my, hw, label, &value, colour);
        if self.phase == Phase::Playing {
            let next = payout(self.count(), g + 1);
            if g + self.count() < TILES as u32 {
                d.centred(mid, my + 88.0, &format!("Next gem {next:.2}x"), 18.0, GREY);
            }
        } else if !matches!(self.phase, Phase::Setup) && BETS[self.bet_i] != self.bet {
            d.centred(mid, my + 88.0, &format!("Next bet {}", money(f64::from(BETS[self.bet_i]))), 18.0, GREY);
        }
        d.centred(mid, my + 112.0, &self.message, 24.0, self.message_colour);
        let again = matches!(self.phase, Phase::Over { at, .. } if at.elapsed().as_secs_f32() < AGAIN_AFTER);
        match (self.phase, pad) {
            (Phase::Playing, true) => duel::controls(&mut d, &[(&[(slots::SP_A, 1.0)], "Reveal"), (&[(slots::SP_X, 1.0)], "Cash out"), (&[(slots::SP_B, 1.0)], "Back")]),
            (Phase::Playing, false) => duel::controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], "Reveal"), (&[(slots::SP_KEYCAP, 1.0)], "Space: Cash out")]),
            (_, true) => duel::controls(
                &mut d,
                &[(&[(slots::SP_A, 1.0)], if again { "Wait" } else { "Bet" }), (&[(slots::SP_LB, 1.5), (slots::SP_RB, 1.5)], "Bet"), (&[(slots::SP_DPAD_LEFT, 1.0), (slots::SP_DPAD_RIGHT, 1.0)], "Mines"), (&[(slots::SP_B, 1.0)], "Back")],
            ),
            (_, false) => duel::controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], "Bet"), (&[(slots::SP_KEY_LEFT, 1.0), (slots::SP_KEY_RIGHT, 1.0)], "Mines"), (&[(slots::SP_KEYCAP, 1.0)], "Up/Down Bet")]),
        }
        d.cmds
    }

    /// For previews: a round with `gems` found, or lost on the next tile.
    #[cfg(test)]
    pub(super) fn preview(&mut self, gems: u32, lost: bool) {
        self.count_i = 1;
        self.mines = (1 << 3) | (1 << 11) | (1 << 22);
        self.bet = 100;
        self.ticket = duel::Ticket { id: 0, bet: 100, max_win: 7_855 };
        self.phase = Phase::Playing;
        let safe: Vec<usize> = (0..TILES).filter(|i| self.mines & (1 << i) == 0).collect();
        for &i in safe.iter().take(gems as usize) {
            self.revealed |= 1 << i;
            self.turned[i] = Some(Instant::now() - std::time::Duration::from_secs(1));
        }
        self.cursor = 7;
        self.message = format!("{:.2}x  Don't get greedy", payout(3, gems));
        self.message_colour = GREEN;
        if lost {
            self.hit = Some(11);
            self.turned[11] = Some(Instant::now() - std::time::Duration::from_secs(1));
            self.end(false);
            self.phase = Phase::Over { won: false, at: Instant::now() - std::time::Duration::from_secs(2) };
            for t in self.turned.iter_mut() {
                *t = Some(Instant::now() - std::time::Duration::from_secs(1));
            }
            self.message = "Poked the wrong hole. -$100".into();
            self.message_colour = RED;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mines_pay_back_99() {
        // The chance of k gems in a row times the pay-out is 0.99 (less the rounding down).
        for &m in &COUNTS {
            for k in 1..=(TILES as u32 - m).min(6) {
                let mut alive = 1.0;
                for i in 0..k {
                    alive *= f64::from(TILES as u32 - m - i) / f64::from(TILES as u32 - i);
                }
                let back = alive * payout(m, k);
                assert!((0.97..=0.99 + 1e-9).contains(&back), "{m} mines, {k} gems: {back}");
            }
        }
        assert_eq!(payout(1, 1), 1.03);
        assert_eq!(payout(24, 1), 24.75);
    }
}
