//! ScamDuel's win and loss effects, shared by every game.
//!
//! Every bet ends in [`super::scamduel::settle`], which calls [`result`]. A payout
//! above the bet is a win, celebrated by tier on the multiplier (the way online
//! casinos do it):
//!
//! - **small** (under 2x): a green flash round the edge and a "+$X" floating up;
//! - **Nice Win** (2x to 10x): the amount pops in the middle with a coin burst;
//! - **BIG WIN** (10x to 50x): a gold banner sweeps in, the amount counts up with
//!   ticks, coins fountain, the screen shakes;
//! - **MEGA WIN** (50x and up): takes over the phone, a longer count-up, coin rain.
//!
//! Anything that pays back the bet or less (a loss, or a partial payout such as
//! Plinko's 0.6x) gets no celebration at all: the screen dims grey for a moment with
//! a dull thud, and the game is ready for the next bet at once.
//!
//! [`draw`] adds the effect over a game's picture each frame; while a BIG or MEGA
//! WIN is up, A skips it ([`skip`]) rather than reaching the game.

use std::sync::Mutex;
use std::time::Instant;

use super::casino::{self as slots, Rng};
use super::casino_phone::{Draw, H, KX, W};
use super::casino_sound::{self as sound, Snd};
use crate::overlay::Cmd;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tier {
    Small,
    Nice,
    Big,
    Mega,
}

impl Tier {
    /// The tier of a win of `paid` on `bet`; `None` when it isn't a win (no more than the bet back).
    pub(super) fn of(bet: u32, paid: u32) -> Option<Tier> {
        if bet == 0 || paid <= bet {
            return None;
        }
        let m = f64::from(paid) / f64::from(bet);
        Some(if m >= 50.0 {
            Tier::Mega
        } else if m >= 10.0 {
            Tier::Big
        } else if m >= 2.0 {
            Tier::Nice
        } else {
            Tier::Small
        })
    }
    /// How long the whole show lasts, and how long its amount takes to count up.
    fn timing(self) -> (f32, f32) {
        match self {
            Tier::Small => (0.9, 0.0),
            Tier::Nice => (1.8, 0.55),
            Tier::Big => (3.6, 1.6),
            Tier::Mega => (6.0, 3.4),
        }
    }
}

struct Show {
    tier: Tier,
    amount: u32,
    mult: f32,
    at: Instant,
    /// Skipped (A): the count-up jumps to the end and the show leaves soon after.
    skipped_at: Option<f32>,
    next_tick: f32,
    rang: bool,
}

struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    age: f32,
    life: f32,
    size: f32,
    spin: f32,
    sparkle: bool,
}

struct Fx {
    show: Option<Show>,
    loss: Option<Instant>,
    parts: Vec<Particle>,
    last: Instant,
    rng: Rng,
}

static FX: Mutex<Option<Fx>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Fx) -> R) -> R {
    let mut g = FX.lock().unwrap_or_else(|e| e.into_inner());
    let fx = g.get_or_insert_with(|| Fx { show: None, loss: None, parts: Vec::new(), last: Instant::now(), rng: Rng::new() });
    f(fx)
}

/// A bet of `bet` was settled with `paid` (0: lost).
pub(super) fn result(bet: u32, paid: u32) {
    match Tier::of(bet, paid) {
        Some(tier) => with(|fx| {
            // A smaller win doesn't cut a bigger one short (Plinko's balls land one after another).
            if let Some(s) = &fx.show
                && s.tier > tier
                && s.at.elapsed().as_secs_f32() < s.tier.timing().0
            {
                return;
            }
            fx.loss = None;
            let mult = paid as f32 / bet as f32;
            fx.show = Some(Show { tier, amount: paid, mult, at: Instant::now(), skipped_at: None, next_tick: 0.0, rang: false });
            match tier {
                Tier::Small => {
                    burst(fx, 440.0, 118.0, 6, true, 140.0);
                }
                Tier::Nice => {
                    sound::play(Snd::FxNice, 0.7, 0.0);
                    burst(fx, 256.0, 470.0, 18, false, 420.0);
                    burst(fx, 256.0, 470.0, 8, true, 300.0);
                }
                Tier::Big => {
                    sound::play(Snd::FxBig, 0.8, 0.0);
                    burst(fx, 256.0, 460.0, 26, false, 560.0);
                }
                Tier::Mega => {
                    sound::play(Snd::FxMega, 0.9, 0.0);
                    burst(fx, 256.0, 430.0, 36, false, 650.0);
                }
            }
            slots::log(&format!("scamduel fx: {tier:?} win {paid} on {bet} ({mult:.2}x)"));
        }),
        None if paid < bet => with(|fx| {
            // No dimming over a celebration, and one thud at a time.
            if fx.show.as_ref().is_some_and(|s| s.at.elapsed().as_secs_f32() < s.tier.timing().0) {
                return;
            }
            if fx.loss.is_some_and(|l| l.elapsed().as_secs_f32() < 0.4) {
                return;
            }
            fx.loss = Some(Instant::now());
            sound::play(Snd::FxThud, 0.35, 0.0);
        }),
        // The bet back exactly: nothing either way.
        None => {}
    }
}

/// A burst of `n` coins (or sparkles) from (`x`, `y`), flung up to `speed` px/s.
fn burst(fx: &mut Fx, x: f32, y: f32, n: usize, sparkle: bool, speed: f32) {
    for _ in 0..n {
        let a = (fx.rng.unit() as f32) * std::f32::consts::TAU;
        let v = speed * (0.35 + 0.65 * fx.rng.unit() as f32);
        fx.parts.push(Particle {
            x,
            y,
            vx: a.cos() * v,
            vy: a.sin() * v - speed * 0.55,
            age: 0.0,
            life: 1.1 + fx.rng.unit() as f32 * 0.8,
            size: if sparkle { 18.0 + fx.rng.unit() as f32 * 22.0 } else { 22.0 + fx.rng.unit() as f32 * 16.0 },
            spin: 4.0 + fx.rng.unit() as f32 * 8.0,
            sparkle,
        });
    }
}

/// A press of A while a BIG or MEGA WIN is up: skips it and answers true (the game doesn't get the press).
pub(super) fn skip() -> bool {
    with(|fx| {
        let Some(s) = &mut fx.show else { return false };
        let t = s.at.elapsed().as_secs_f32();
        if s.tier < Tier::Big || t >= s.tier.timing().0 {
            return false;
        }
        match s.skipped_at {
            // A second press: gone.
            Some(_) => fx.show = None,
            None => s.skipped_at = Some(t),
        }
        true
    })
}

/// For the previews: starts the effect of `bet` paying `paid`, as it looks `t` seconds in.
#[cfg(test)]
pub(super) fn stage(bet: u32, paid: u32, t: f32) {
    with(|fx| {
        fx.show = None;
        fx.loss = None;
        fx.parts.clear();
    });
    result(bet, paid);
    let back = |i: Instant| i.checked_sub(std::time::Duration::from_secs_f32(t)).unwrap_or(i);
    with(|fx| {
        if let Some(s) = &mut fx.show {
            s.at = back(s.at);
            s.next_tick = t + 10.0;
            s.rang = true;
        }
        fx.loss = fx.loss.map(back);
        // Fly the particles for `t`, in small steps.
        let mut left = t;
        while left > 0.0 {
            let dt = left.min(0.02);
            for p in &mut fx.parts {
                p.age += dt;
                p.vy += 900.0 * dt * if p.sparkle { 0.35 } else { 1.0 };
                p.x += p.vx * dt;
                p.y += p.vy * dt;
            }
            left -= dt;
        }
        fx.last = Instant::now();
    });
}

fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.70158, 2.70158);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn money(v: u32) -> String {
    super::scamduel::money(f64::from(v))
}

/// Shifts everything already drawn by (`dx`, `dy`): the screen shaking.
fn shake(cmds: &mut [Cmd], dx: f32, dy: f32) {
    for c in cmds {
        match c {
            Cmd::Text { x, y, .. } | Cmd::Bold { x, y, .. } | Cmd::Rect { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Cmd::Image { x, y, clip, .. } => {
                *x += dx;
                *y += dy;
                if clip[2] > clip[0] {
                    clip[0] += dx;
                    clip[2] += dx;
                    clip[1] += dy;
                    clip[3] += dy;
                }
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

/// A glowing border round the whole screen in `c`, `a` strong.
fn edge_glow(d: &mut Draw, c: [u8; 3], a: f32) {
    let (w, h) = (W as f32, H as f32);
    for k in 0..7 {
        let t = 4.0;
        let o = k as f32 * t;
        let al = (a * 200.0 * (1.0 - k as f32 / 7.0).powi(2)) as u8;
        let col = [c[0], c[1], c[2], al];
        d.rect(o, o, w - 2.0 * o, t, col);
        d.rect(o, h - o - t, w - 2.0 * o, t, col);
        d.rect(o, o + t, t, h - 2.0 * o - 2.0 * t, col);
        d.rect(w - o - t, o + t, t, h - 2.0 * o - 2.0 * t, col);
    }
}

/// Adds the running effect over a game's picture (`d`, already drawn).
pub(super) fn draw(d: &mut Draw) {
    with(|fx| {
        let now = Instant::now();
        let dt = now.duration_since(fx.last).as_secs_f32().min(0.05);
        fx.last = now;

        // The loss: a quick grey dim, then gone.
        if let Some(l) = fx.loss {
            let t = l.elapsed().as_secs_f32();
            if t < 0.45 {
                let a = (1.0 - t / 0.45) * 0.42;
                d.rect(0.0, 0.0, W as f32, H as f32, [18, 20, 28, (a * 255.0) as u8]);
            } else {
                fx.loss = None;
            }
        }

        let mut over = Vec::new();
        let mut gone = false;
        if let Some(s) = &mut fx.show {
            let t = s.at.elapsed().as_secs_f32();
            let (len, roll) = s.tier.timing();
            // A skipped show counts to the end at once and leaves 0.8 s later.
            let len = s.skipped_at.map_or(len, |k| (k + 0.8).min(len));
            if t >= len {
                gone = true;
            } else {
                let p = if roll <= 0.0 || s.skipped_at.is_some() { 1.0 } else { (t / roll).min(1.0) };
                // Count up fast, then slow at the end (it lingers on the big number).
                let shown = (s.amount as f32 * (1.0 - (1.0 - p).powi(3))).round() as u32;
                let fade = ((len - t) / 0.35).min(1.0);
                // Ticks while counting, faster and higher as it goes; the register at the end.
                if roll > 0.0 && p < 1.0 && t >= s.next_tick {
                    sound::play_at(Snd::FxTick, 0.45, 0.0, 1.0 + p * 0.9);
                    s.next_tick = t + 0.09 - 0.055 * p;
                }
                if roll > 0.0 && p >= 1.0 && !s.rang {
                    s.rang = true;
                    sound::play(Snd::CashOut, 0.6, 0.0);
                }
                let mut o = Draw { cmds: Vec::new(), a: d.a * fade };
                match s.tier {
                    Tier::Small => {
                        edge_glow(&mut o, [40, 235, 140], 1.0 - t / len);
                        // Rises under the balance, as if dropping into it.
                        let text = format!("+{}", money(s.amount));
                        let size = 26.0;
                        let y = 112.0 - t * 30.0;
                        o.bold(W as f32 - 24.0 - slots::est(&text, size, true), y, text, size, [60, 240, 150, 255]);
                    }
                    Tier::Nice => {
                        edge_glow(&mut o, [40, 235, 140], 0.8 * (1.0 - t / len));
                        let k = ease_out_back((t / 0.3).min(1.0));
                        o.rect(0.0, 420.0, W as f32, 110.0, [8, 10, 18, (150.0 * k.min(1.0)) as u8]);
                        o.centred(256.0, 428.0, &format!("{:.2}x", s.mult), 22.0 * k, [235, 200, 90, 255]);
                        o.centred(256.0, 455.0, &format!("+{}", money(shown)), 54.0 * k, [60, 240, 150, 255]);
                    }
                    Tier::Big | Tier::Mega => {
                        let mega = s.tier == Tier::Mega;
                        let pulse = 0.5 + 0.5 * (t * 7.0).sin();
                        if mega {
                            let a = (t / 0.3).min(1.0) * 0.86;
                            o.rect(0.0, 0.0, W as f32, H as f32, [10, 4, 22, (a * 255.0) as u8]);
                            // Light rays: soft gold glows behind the words.
                            o.image(256.0 - 260.0 * KX, 200.0, 520.0 * KX, 520.0, slots::SP_GLOW, 0.5 + 0.3 * pulse, [0.0; 4]);
                        }
                        edge_glow(&mut o, [255, 200, 60], 0.6 + 0.4 * pulse);
                        // The banner sweeps in from the left and settles.
                        let k = ease_out_back((t / 0.35).min(1.0));
                        let bx = (1.0 - k) * -(W as f32);
                        let by = if mega { 330.0 } else { 380.0 };
                        let bh = if mega { 300.0 } else { 210.0 };
                        o.rect(bx, by, W as f32, bh, [12, 8, 26, 235]);
                        o.rect(bx, by, W as f32, 4.0, [255, 200, 60, 255]);
                        o.rect(bx, by + bh - 4.0, W as f32, 4.0, [255, 200, 60, 255]);
                        let title = if mega { "MEGA WIN" } else { "BIG WIN" };
                        let tc = if mega { [255, (110.0 + 120.0 * pulse) as u8, 200, 255] } else { [255, 210, 70, 255] };
                        let ts = if mega { 68.0 + 6.0 * pulse } else { 58.0 + 4.0 * pulse };
                        o.centred(256.0 + bx, by + 16.0, title, ts, tc);
                        o.centred(256.0 + bx, by + if mega { 122.0 } else { 92.0 }, &money(shown), if mega { 64.0 } else { 52.0 }, WHITE);
                        o.centred(256.0 + bx, by + bh - 44.0, &format!("{:.1}x", s.mult), 24.0, [235, 200, 90, 255]);
                        if t > 0.8 && s.skipped_at.is_none() {
                            o.centred(256.0, by + bh + 18.0, "A  skip", 16.0, [170, 180, 205, (200.0 * fade) as u8]);
                        }
                    }
                }
                // Coins keep coming while it counts up.
                let flowing = p < 1.0 || t < 0.6;
                if flowing {
                    match s.tier {
                        Tier::Big if fx.rng.unit() < 0.5 => burst_one(&mut fx.rng, &mut fx.parts, 256.0, 470.0, 480.0),
                        Tier::Mega => rain(&mut fx.rng, &mut fx.parts, 2),
                        _ => {}
                    }
                }
                // The screen shakes as it lands.
                let shake_amp = match s.tier {
                    Tier::Big => 7.0,
                    Tier::Mega => 11.0,
                    _ => 0.0,
                } * (1.0 - t / 0.35).max(0.0);
                if shake_amp > 0.0 {
                    let dx = (t * 83.0).sin() * shake_amp;
                    let dy = (t * 61.0).cos() * shake_amp * 0.6;
                    shake(&mut d.cmds, dx, dy);
                }
                over = o.cmds;
            }
        }
        if gone {
            fx.show = None;
        }
        d.cmds.extend(over);

        // The coins and sparkles: fall, spin (a coin seen edge-on is thin), fade at the end.
        for p in &mut fx.parts {
            p.age += dt;
            p.vy += 900.0 * dt * if p.sparkle { 0.35 } else { 1.0 };
            p.x += p.vx * dt;
            p.y += p.vy * dt;
        }
        fx.parts.retain(|p| p.age < p.life && p.y < H as f32 + 60.0);
        for p in &fx.parts {
            let a = ((p.life - p.age) / (p.life * 0.3)).min(1.0);
            if p.sparkle {
                let s = p.size * (0.7 + 0.3 * (p.age * p.spin).sin());
                d.image(p.x - s * KX / 2.0, p.y - s / 2.0, s * KX, s, slots::SP_SPARKLE, a, [0.0; 4]);
            } else {
                let w = p.size * KX * (p.age * p.spin).cos().abs().max(0.12);
                d.image(p.x - w / 2.0, p.y - p.size / 2.0, w, p.size, slots::SP_COIN, a, [0.0; 4]);
            }
        }
    });
}

/// Coins falling from above the screen (a MEGA WIN's rain).
fn rain(rng: &mut Rng, parts: &mut Vec<Particle>, n: usize) {
    let to = (rng, parts);
    for _ in 0..n {
        let x = to.0.unit() as f32 * W as f32;
        to.1.push(Particle {
            x,
            y: -30.0,
            vx: (to.0.unit() as f32 - 0.5) * 60.0,
            vy: 150.0 + to.0.unit() as f32 * 200.0,
            age: 0.0,
            life: 2.6,
            size: 20.0 + to.0.unit() as f32 * 18.0,
            spin: 3.0 + to.0.unit() as f32 * 6.0,
            sparkle: to.0.unit() < 0.25,
        });
    }
}

/// One coin flung up from (`x`, `y`) (a BIG WIN's fountain).
fn burst_one(rng: &mut Rng, parts: &mut Vec<Particle>, x: f32, y: f32, speed: f32) {
    let a = -std::f32::consts::FRAC_PI_2 + (rng.unit() as f32 - 0.5) * 1.6;
    let v = speed * (0.6 + 0.4 * rng.unit() as f32);
    parts.push(Particle {
        x,
        y,
        vx: a.cos() * v,
        vy: a.sin() * v,
        age: 0.0,
        life: 1.6,
        size: 22.0 + rng.unit() as f32 * 14.0,
        spin: 4.0 + rng.unit() as f32 * 8.0,
        sparkle: false,
    });
}

const WHITE: [u8; 4] = [255, 255, 255, 255];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_profit_is_celebrated() {
        assert_eq!(Tier::of(100, 0), None);
        assert_eq!(Tier::of(100, 60), None, "a partial payout is a loss, not a win");
        assert_eq!(Tier::of(100, 100), None);
        assert_eq!(Tier::of(100, 110), Some(Tier::Small));
        assert_eq!(Tier::of(100, 200), Some(Tier::Nice));
        assert_eq!(Tier::of(100, 1_000), Some(Tier::Big));
        assert_eq!(Tier::of(100, 5_000), Some(Tier::Mega));
    }
}
