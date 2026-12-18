//! ScamDuel: the phone app's own screens. The lobby (pick a game), Plinko and
//! Rocket; the slot machine lives in `casino_phone` (the same game as the cabinet).
//!
//! Every game takes its stake from the player's real cash before it plays
//! (`casino::take_stake`) and pays wins through the game's own payment call,
//! one at a time on the payer thread (`pay_later`), so the phone keeps moving
//! while the game books them.
//!
//! The odds (return to player, the share of stakes paid back over many plays):
//! Plinko about 99% on every risk level (`the_plinko_tables_pay_back_99`),
//! Rocket 99% for any cash-out point (`crash_point`).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use super::casino::{self as slots, BETS, GOLD, GREY, Rng, SP_LOGO, WHITE};
use super::casino_phone::{Draw, H, KX, W};
use super::casino_sound::{self as sound, Snd};
use crate::overlay::Cmd;

pub(super) const GREEN: [u8; 4] = [40, 235, 140, 255];
pub(super) const RED: [u8; 4] = [255, 80, 95, 255];
const BG: [u8; 4] = [13, 16, 30, 255];
pub(super) const PANEL: [u8; 4] = [24, 29, 50, 255];
pub(super) const PANEL_HI: [u8; 4] = [34, 44, 74, 255];

/// One of `lines`, a different one most times (the app's patter: GTA's sense of humour), with `{}` as `fill`.
pub(super) fn quip(lines: &[&str], fill: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let k = N.fetch_add(1, Ordering::Relaxed).wrapping_mul(2_654_435_761) ^ Instant::now().elapsed().subsec_nanos();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    lines[((k ^ t) as usize >> 3) % lines.len()].replace("{}", fill)
}

/// The buttons pressed this tick (edges), pad or keyboard.
#[derive(Clone, Copy, Default)]
pub(super) struct Keys {
    pub(super) up: bool,
    pub(super) down: bool,
    pub(super) left: bool,
    pub(super) right: bool,
    pub(super) a: bool,
    pub(super) b: bool,
    pub(super) lb: bool,
    pub(super) rb: bool,
    pub(super) x: bool,
    pub(super) y: bool,
}

// ---------------------------------------------------------------- money

static PENDING: AtomicU32 = AtomicU32::new(0);
static NEXT_STAKE: AtomicU64 = AtomicU64::new(1);
static FAILED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

enum Job {
    Stake { id: u64, bet: u32, what: &'static str },
    Pay { win: u32, what: String },
}

static MONEY: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

/// Sends `job` to the money thread: stakes and payments go to the game one at a time, in order,
/// so the phone never waits for the game (about 0.3 to 0.7 s a call).
fn queue(job: Job) {
    let tx = MONEY.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("scamduel-money".into()).spawn(move || {
            for job in rx {
                match job {
                    Job::Stake { id, bet, what } => match slots::take_stake(bet) {
                        Ok((before, after)) => slots::log(&format!("scamduel {what}: bet {bet}, game cash {before} -> {after}")),
                        Err(e) => {
                            slots::log(&format!("scamduel {what}: bet {bet} FAILED: {e}"));
                            FAILED.lock().unwrap_or_else(|e| e.into_inner()).push(id);
                        }
                    },
                    Job::Pay { win, what } => match slots::pay(win) {
                        Ok((a, filed, b)) => slots::log(&format!("scamduel {what}: paid {win} (filed {filed}), game cash {a} -> {b}")),
                        Err(e) => slots::log(&format!("scamduel {what}: win {win} NOT PAID: {e}")),
                    },
                }
                PENDING.fetch_sub(1, Ordering::AcqRel);
            }
        });
        tx
    });
    PENDING.fetch_add(1, Ordering::AcqRel);
    QUEUED.fetch_add(1, Ordering::AcqRel);
    if tx.send(job).is_err() {
        PENDING.fetch_sub(1, Ordering::AcqRel);
    }
}

static WATCH: AtomicBool = AtomicBool::new(false);
static QUEUED: AtomicU64 = AtomicU64::new(0);
static CASH_SEEN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static CASH_SEQ: AtomicU64 = AtomicU64::new(0);

/// Reads the player's cash about once a second on a thread of its own while `on` (the app open and
/// nothing in play that changes it), so the phone never waits for the game.
pub(super) fn watch_cash(on: bool) {
    WATCH.store(on, Ordering::Release);
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new().name("scamduel-cash".into()).spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                if !WATCH.load(Ordering::Acquire) || paying() != 0 {
                    continue;
                }
                let q0 = QUEUED.load(Ordering::Acquire);
                if let Ok((c, _, _)) = super::actions::casino_money(0, 0, std::time::Duration::from_millis(500))
                    && QUEUED.load(Ordering::Acquire) == q0
                    && paying() == 0
                    && WATCH.load(Ordering::Acquire)
                {
                    CASH_SEEN.store(c, Ordering::Release);
                    CASH_SEQ.fetch_add(1, Ordering::AcqRel);
                }
            }
        });
    });
}

/// The cash the watcher read, if it read one since `seen` (which it moves on).
pub(super) fn cash_read(seen: &mut u64) -> Option<i64> {
    let seq = CASH_SEQ.load(Ordering::Acquire);
    if seq == *seen {
        return None;
    }
    *seen = seq;
    Some(CASH_SEEN.load(Ordering::Acquire))
}

/// Pays `win` (after every stake and payment before it); `what` is for the log.
pub(super) fn pay_later(win: u32, what: String) {
    if win > 0 {
        queue(Job::Pay { win, what });
    }
}

/// Stakes and payments still on their way to the game.
pub(super) fn paying() -> u32 {
    PENDING.load(Ordering::Acquire)
}

/// Whether the game turned down the stake `id` (its play then pays nothing).
pub(super) fn stake_failed(id: u64) -> bool {
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).contains(&id)
}

// ---------------------------------------------------------------- limits

/// The most a day's play can win (profit, in-game day), like a real site's daily withdrawal limit.
pub(super) const DAILY_PROFIT: i64 = 25_000;
/// The game's pocket cap.
const CAP: i64 = super::wallet::CASH_CAP;

/// What ScamDuel has promised and won today.
struct Ledger {
    /// Max wins of bets still in play (each may pay up to its own).
    reserved: i64,
    /// Payouts less stakes since the in-game day began.
    profit: i64,
    /// The clock hour last seen (the day turns when it goes back).
    hour: Option<i32>,
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger { reserved: 0, profit: 0, hour: None });

fn ledger() -> std::sync::MutexGuard<'static, Ledger> {
    LEDGER.lock().unwrap_or_else(|e| e.into_inner())
}

/// A bet in play: its stake, and the most it may pay (stated when it was placed).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Ticket {
    pub(super) id: u64,
    pub(super) bet: u32,
    pub(super) max_win: u32,
}

/// Why a bet can't be placed, or the most it could pay if it were (`bet` from `cash`).
pub(super) fn max_win_for(bet: u32, cash: Option<i64>) -> Result<u32, String> {
    let Some(c) = cash else { return Err("Counting your money...".into()) };
    if c < i64::from(bet) {
        return Err(quip(&["Can't cover {}. Bet smaller, champ.", "{}? With what, sweetheart?", "Broke. {} is out of your league."], &money(f64::from(bet))));
    }
    let l = ledger();
    let pocket = CAP - (c - i64::from(bet)) - l.reserved;
    let day = DAILY_PROFIT - (l.profit - i64::from(bet)) - l.reserved;
    let max = pocket.min(day);
    if max <= i64::from(bet) {
        return Err(if pocket <= day {
            quip(&["Pocket's full. Go spend some money.", "Your pockets are bulging. Spend some first."], "")
        } else {
            quip(&["Daily limit hit. Our lawyers are reviewing your winnings.", "That's enough winning for today. Come back tomorrow."], "")
        });
    }
    Ok(max.min(i64::from(u32::MAX)) as u32)
}

/// Places `bet`: takes it from the balance the phone knows, sends it to the game, and holds its max win:
/// the limits' room, or less where the game can't pay more (`top`, the most this bet could ever win). A
/// game that has several bets in play at once (Plinko's balls) must pass `top`, or the first bet would
/// hold all the room and refuse the rest.
pub(super) fn open_bet(bet: u32, top: Option<u32>, what: &'static str, cash: &mut Option<i64>) -> Result<Ticket, String> {
    let max_win = match max_win_for(bet, *cash) {
        Ok(m) => top.map_or(m, |t| m.min(t.max(bet))),
        Err(e) => {
            sound::play(Snd::Denied, 0.6, 0.0);
            return Err(e);
        }
    };
    let id = stake(bet, what, cash)?;
    let mut l = ledger();
    l.reserved += i64::from(max_win);
    l.profit -= i64::from(bet);
    slots::log(&format!("scamduel {what}: max win {max_win} (today's profit {}, held {})", l.profit, l.reserved));
    Ok(Ticket { id, bet, max_win })
}

/// Today's wins for the lobby: profitable wins per game (in [`GAMES`] order), and the best one (amount, game).
static TODAY: Mutex<([u32; 5], u32, usize)> = Mutex::new(([0; 5], 0, 0));

/// Counts a profitable win of `paid` on the game `what` starts with ("plinko 4x ...").
fn note_win(what: &str, paid: u32) {
    let game = what.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    let Some(i) = GAMES.iter().position(|g| g.0.to_ascii_lowercase() == game) else { return };
    let mut t = TODAY.lock().unwrap_or_else(|e| e.into_inner());
    t.0[i] += 1;
    if paid > t.1 {
        t.1 = paid;
        t.2 = i;
    }
}

/// For previews: a day with a few wins on the books.
#[cfg(test)]
pub(super) fn preview_today() {
    note_win("plinko 4x on 100", 400);
    note_win("plinko 24x on 100", 2_400);
    note_win("rocket cash out", 300);
}

/// Settles a bet that won `win` (0: lost): pays at most its max win; answers what was paid.
pub(super) fn settle(t: Ticket, win: u32, what: String, cash: &mut Option<i64>) -> u32 {
    let mut l = ledger();
    l.reserved -= i64::from(t.max_win);
    if stake_failed(t.id) {
        // The game never took it: as if it was never placed.
        l.profit += i64::from(t.bet);
        return 0;
    }
    let paid = win.min(t.max_win);
    l.profit += i64::from(paid);
    drop(l);
    super::scamduel_fx::result(t.bet, paid);
    if paid > t.bet {
        note_win(&what, paid);
    }
    if paid < win {
        slots::log(&format!("scamduel {what}: win {win} held to the max win {}", t.max_win));
    }
    if paid > 0 {
        pay_later(paid, what);
        if let Some(c) = cash {
            *c += i64::from(paid);
        }
    }
    paid
}

/// Watches the game's clock: profit resets when the in-game day turns (the hour goes back).
pub(super) fn day_tick() {
    let Some(h) = super::actions::game_hour() else { return };
    let mut l = ledger();
    if let Some(was) = l.hour
        && h < was
    {
        slots::log(&format!("scamduel: a new in-game day (profit was {})", l.profit));
        l.profit = 0;
        *TODAY.lock().unwrap_or_else(|e| e.into_inner()) = ([0; 5], 0, 0);
    }
    l.hour = Some(h);
}

/// Profit left today (for the lobby).
pub(super) fn day_left() -> i64 {
    let l = ledger();
    (DAILY_PROFIT - l.profit.max(0) - l.reserved).max(0)
}

/// Test hook: today's profit set to `p`.
pub(super) fn set_profit(p: i64) {
    ledger().profit = p;
}

/// Takes `bet` from the balance the phone knows and sends it to the game: the stake's id, or why not
/// (shown, with the denied sound).
pub(super) fn stake(bet: u32, what: &'static str, cash: &mut Option<i64>) -> Result<u64, String> {
    let why = match cash {
        None => "Counting your money...".to_string(),
        Some(c) if *c < i64::from(bet) => quip(&["Can't cover {}. Bet smaller, champ.", "{}? With what, sweetheart?", "Broke. {} is out of your league."], &money(f64::from(bet))),
        Some(c) => {
            *c -= i64::from(bet);
            let id = NEXT_STAKE.fetch_add(1, Ordering::Relaxed);
            queue(Job::Stake { id, bet, what });
            return Ok(id);
        }
    };
    sound::play(Snd::Denied, 0.6, 0.0);
    Err(why)
}

pub(super) fn bet_keys(k: &Keys, bet_i: &mut usize, down_key: bool, up_key: bool) {
    if k.rb || up_key {
        if *bet_i + 1 < BETS.len() {
            *bet_i += 1;
            sound::play(Snd::ClickUp, 0.6, 0.0);
        } else {
            sound::play(Snd::Denied, 0.45, 0.0);
        }
    }
    if k.lb || down_key {
        if *bet_i > 0 {
            *bet_i -= 1;
            sound::play(Snd::ClickDown, 0.6, 0.0);
        } else {
            sound::play(Snd::Denied, 0.45, 0.0);
        }
    }
}

pub(super) fn money(v: f64) -> String {
    let v = v.floor() as i64;
    let digits = v.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${out}", if v < 0 { "-" } else { "" })
}

// ---------------------------------------------------------------- shared drawing

/// The top bar every ScamDuel screen has: the word mark, the game's name, the balance.
pub(super) fn top_bar(d: &mut Draw, game: &str, cash: Option<i64>) {
    d.rect(0.0, 0.0, W as f32, H as f32, BG);
    d.rect(0.0, 0.0, W as f32, 118.0, [18, 22, 40, 255]);
    d.rect(0.0, 118.0, W as f32, 3.0, GREEN);
    let lw = 290.0;
    d.image(8.0, 8.0, lw, lw * 170.0 / 900.0 / KX, SP_LOGO, 1.0, [0.0; 4]);
    if !game.is_empty() {
        d.bold(30.0, 82.0, game, 24.0, [215, 222, 240, 255]);
    }
    // Balance chip.
    let text = cash.map_or("...".into(), |c| money(c as f64));
    let w = (slots::est(&text, 26.0, true) * KX + 30.0).max(130.0);
    let bx = W as f32 - 16.0 - w;
    d.rect(bx, 30.0, w, 60.0, [8, 10, 20, 255]);
    d.rect(bx, 30.0, 3.0, 60.0, GREEN);
    d.text(bx + 14.0, 35.0, "BALANCE", 14.0, [170, 180, 205, 255]);
    d.bold(bx + 14.0, 53.0, text, 26.0, WHITE);
}

/// The controls bar at the bottom: (icons, label) items.
pub(super) fn controls(d: &mut Draw, items: &[(&[(u16, f32)], &str)]) {
    let by = H as f32 - 92.0;
    d.rect(0.0, by - 14.0, W as f32, 78.0, [0, 0, 0, 150]);
    // Smaller when they would not fit across.
    let width = |icon: f32, size: f32, gap: f32| -> f32 {
        items.iter().map(|(icons, label)| icons.iter().map(|&(_, w)| icon * w * KX + 4.0).sum::<f32>() + 3.0 + slots::est(label, size, false) + gap).sum()
    };
    let (mut icon, mut size, mut gap) = (36.0, 19.0, 20.0);
    if width(icon, size, gap) > W as f32 - 30.0 {
        (icon, size, gap) = (30.0, 16.0, 12.0);
    }
    let mut bx = ((W as f32 - width(icon, size, gap) + gap) / 2.0).clamp(10.0, 22.0);
    for (icons, label) in items {
        for &(sp, w) in *icons {
            d.image(bx, by + (36.0 - icon) / 2.0, icon * w * KX, icon, sp, 1.0, [0.0; 4]);
            bx += icon * w * KX + 4.0;
        }
        d.text(bx + 3.0, by + 7.0 + (19.0 - size) / 2.0, *label, size, WHITE);
        bx += 3.0 + slots::est(label, size, false) + gap;
    }
}

pub(super) fn meter(d: &mut Draw, x: f32, y: f32, w: f32, label: &str, value: &str, colour: [u8; 4]) {
    d.rect(x, y, w, 76.0, PANEL);
    d.rect(x, y, w, 3.0, if colour == WHITE { [70, 80, 120, 255] } else { colour });
    d.text(x + 14.0, y + 9.0, label, 15.0, GREY);
    d.bold(x + 14.0, y + 30.0, value, 30.0, colour);
}

/// The most a bet can pay, on the meter's label line at the right (`held`: the max win of a bet in play).
pub(super) fn max_tag(d: &mut Draw, x: f32, y: f32, w: f32, bet: u32, cash: Option<i64>, held: Option<u32>, short: bool) {
    let (text, colour) = match held.map(Ok).unwrap_or_else(|| max_win_for(bet, cash)) {
        Ok(m) => (format!("{}{}", if short { "MAX " } else { "MAX WIN " }, money(f64::from(m))), [235, 200, 90, 255]),
        Err(_) if cash.is_some_and(|c| c >= i64::from(bet)) => ("LIMIT HIT".to_string(), RED),
        Err(_) => return,
    };
    let size = if short { 12.0 } else { 13.0 };
    d.text(x + w - 12.0 - slots::est(&text, size, false), y + 10.0, &text, size, colour);
}

// ---------------------------------------------------------------- lobby

pub(super) const GAMES: [(&str, &str); 5] = [
    ("Slots", "Pull it. Pull it again."),
    ("Plinko", "Watch your balls drop."),
    ("Rocket", "Pull out before it blows."),
    ("Mines", "Know when to stop poking."),
    ("Roulette", "Spread 'em on red, baby."),
];

pub(super) fn lobby_cmds(sel: usize, cash: Option<i64>, pad: bool, open: f32, pulse: f32) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::with_capacity(120), a: 1.0 };
    d.rect(0.0, 0.0, W as f32, H as f32, [6, 8, 16, 255]);
    d.a = open;
    let mid = W as f32 / 2.0;
    d.rect(0.0, 0.0, W as f32, H as f32, BG);
    // The hero: the word mark large, the balance under it.
    d.rect(0.0, 0.0, W as f32, 236.0, [18, 22, 42, 255]);
    let lw = 470.0;
    let lh = lw * 170.0 / 900.0 / KX;
    d.image(mid - lw / 2.0, 6.0, lw, lh, SP_LOGO, 1.0, [0.0; 4]);
    let text = cash.map_or("...".into(), |c| money(c as f64));
    let label = "BALANCE";
    let bw = (slots::est(&text, 32.0, true) + slots::est(label, 16.0, false) + 58.0).max(260.0);
    let by = 6.0 + lh + 6.0;
    d.rect(mid - bw / 2.0, by, bw, 54.0, [8, 10, 20, 255]);
    d.rect(mid - bw / 2.0, by + 51.0, bw, 3.0, GREEN);
    let lx = mid - bw / 2.0 + 20.0;
    d.text(lx, by + 17.0, label, 16.0, [170, 180, 205, 255]);
    d.bold(lx + slots::est(label, 16.0, false) + 18.0, by + 8.0, text, 32.0, WHITE);
    d.centred(mid, by + 66.0, "Real cash. Instant payouts. Zero regrets.*", 19.0, [205, 212, 232, 255]);
    let left = day_left();
    let today = *TODAY.lock().unwrap_or_else(|e| e.into_inner());
    let (line, c) = if left > 0 && today.1 > 0 {
        (format!("Best win today: {} on {}   |   Win limit: {} left", money(f64::from(today.1)), GAMES[today.2].0, money(left as f64)), [150, 160, 190, 255])
    } else if left > 0 {
        (format!("Daily win limit: {} left", money(left as f64)), [150, 160, 190, 255])
    } else {
        ("Daily win limit reached. Come back tomorrow.".to_string(), RED)
    };
    d.centred(mid, by + 94.0, &line, 15.0, c);
    d.rect(0.0, 236.0, W as f32, 3.0, GREEN);
    // Live wins from "other players" scrolling by (all made up, like the rest of the city).
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    let (tx0, tx1) = (160.0, W as f32 - 20.0);
    let mut x = tx1 - ((secs * 55.0) % 4000.0) as f32;
    let mut k = 0u32;
    while x < tx1 && k < 60 {
        let (who, amount, game) = ticker_entry(k);
        let parts = [(who.to_string(), [205, 212, 232, 255], false), (" won ".to_string(), [130, 138, 165, 255], false), (money(f64::from(amount)), GOLD, true), (format!(" on {game}"), [130, 138, 165, 255], false), ("    |    ".to_string(), [70, 80, 110, 255], false)];
        for (s, c, b) in parts {
            let w = slots::est(&s, 16.0, b);
            if x + w > tx0 && x < tx1 {
                if b { d.bold(x, 258.0, s, 16.0, c) } else { d.text(x, 258.0, s, 16.0, c) }
            }
            x += w;
        }
        k += 1;
    }
    // The ends of the ticker fade into the background (and cover what ran past).
    d.rect(0.0, 244.0, tx0, 40.0, BG);
    d.rect(tx1, 244.0, W as f32 - tx1, 40.0, BG);
    for j in 0..6 {
        d.rect(tx0 + j as f32 * 6.0, 244.0, 6.0, 40.0, slots::fade(BG, 1.0 - j as f32 / 6.0));
        d.rect(tx1 - (j + 1) as f32 * 6.0, 244.0, 6.0, 40.0, slots::fade(BG, 1.0 - j as f32 / 6.0));
    }
    d.bold(30.0, 254.0, "LIVE WINS", 19.0, GREEN);
    // The game with the most wins today is HOT.
    let hot_game = today.0.iter().enumerate().max_by_key(|&(_, &n)| n).filter(|&(_, &n)| n > 0).map(|(i, _)| i);
    // The games.
    let (cx, cw, ch, gap) = (24.0, W as f32 - 48.0, 108.0, 8.0);
    let icons = [slots::SP_SEVEN, slots::SP_PLINKO_ICON, slots::SP_ROCKET, slots::SP_MINES_ICON, slots::SP_ROULETTE_ICON];
    for (i, (name, line)) in GAMES.iter().enumerate() {
        let y = 290.0 + i as f32 * (ch + gap);
        let hot = i == sel;
        if hot {
            d.rect(cx - 3.0, y - 3.0, cw + 6.0, ch + 6.0, slots::fade(GREEN, 0.75 + 0.25 * pulse));
        }
        d.rect(cx, y, cw, ch, if hot { [36, 48, 84, 255] } else { PANEL });
        // The picture on a darker tile.
        let tile = 92.0;
        let tx0 = cx + 12.0;
        d.rect(tx0, y + (ch - tile) / 2.0, tile * KX, tile, [10, 12, 24, 255]);
        let pic = 80.0;
        d.image(tx0 + (tile - pic) / 2.0 * KX, y + (ch - pic) / 2.0, pic * KX, pic, icons[i], 1.0, [0.0; 4]);
        let tx = tx0 + tile * KX + 20.0;
        d.bold(tx, y + 18.0, *name, 34.0, WHITE);
        if hot_game == Some(i) {
            let bx = tx + slots::est(name, 34.0, true) + 12.0;
            let bw = slots::est("HOT", 14.0, true) + 14.0;
            d.rect(bx, y + 26.0, bw, 22.0, [255, 90, 40, (200.0 + 55.0 * pulse) as u8]);
            d.bold(bx + 7.0, y + 28.0, "HOT", 14.0, WHITE);
        }
        d.text(tx, y + 66.0, *line, 19.0, if hot { [150, 255, 200, 255] } else { [185, 195, 220, 255] });
        if hot {
            let pw = 78.0;
            d.rect(cx + cw - pw - 14.0, y + (ch - 36.0) / 2.0, pw, 36.0, GREEN);
            let tw = slots::est("PLAY", 18.0, true);
            d.bold(cx + cw - pw - 14.0 + (pw - tw) / 2.0, y + (ch - 36.0) / 2.0 + 7.0, "PLAY", 18.0, [8, 24, 16, 255]);
        }
    }
    d.text(30.0, 866.0, "*ScamDuel, its affiliates and assigns shall not be held liable", 13.0, [130, 138, 165, 255]);
    d.text(30.0, 883.0, "for any losses, regrets or life choices. Void where prohibited.", 13.0, [130, 138, 165, 255]);
    if pad {
        controls(&mut d, &[(&[(slots::SP_A, 1.0)], "Play"), (&[(slots::SP_DPAD_UP, 1.0), (slots::SP_DPAD_DOWN, 1.0)], "Choose"), (&[(slots::SP_B, 1.0)], "Close")]);
    } else {
        controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], "Play (Enter)"), (&[(slots::SP_KEYCAP, 1.0)], "Close (Backspace)")]);
    }
    d.cmds
}

/// The `k`th made-up win in the lobby's ticker: who, how much, where.
fn ticker_entry(k: u32) -> (&'static str, u32, &'static str) {
    const WHO: [&str; 16] = [
        "xXJuiceboxXx", "BigTuna69", "LeonidaLarry", "CryptoChad", "MuscleMommy", "ViceViceBaby", "GatorGrandpa", "DegenDanny",
        "SunburntSteve", "OnlyFlans", "SwampKing", "TanLinesTina", "BoatDad420", "MiamiMikey", "Kayla.exe", "RentMoneyRon",
    ];
    let h = k.wrapping_mul(2_654_435_761) ^ 0x5bd1_e995;
    let game = GAMES[(h % 5) as usize].0;
    // Mostly modest, now and then a big one (the big ones are what you remember).
    let base = [120, 250, 480, 900, 1_600, 3_200, 7_500, 15_000][((h >> 8) % 8) as usize];
    let amount = base + ((h >> 16) % 97) * 10;
    (WHO[((h >> 4) % 16) as usize], amount, game)
}

// ---------------------------------------------------------------- Plinko

const ROWS: usize = 12;
const RISKS: [&str; 3] = ["Low", "Medium", "High"];
/// Pay-outs (times the bet) by bucket, for 12 rows of pegs; about 99% back each (see the test).
const TABLES: [[f32; ROWS + 1]; 3] = [
    [10.0, 3.0, 1.6, 1.4, 1.1, 1.0, 0.5, 1.0, 1.1, 1.4, 1.6, 3.0, 10.0],
    [33.0, 11.0, 4.0, 2.0, 1.1, 0.6, 0.3, 0.6, 1.1, 2.0, 4.0, 11.0, 33.0],
    [170.0, 24.0, 8.1, 2.0, 0.7, 0.2, 0.2, 0.2, 0.7, 2.0, 8.1, 24.0, 170.0],
];
/// Seconds from one peg to the next.
const HOP: f32 = 0.13;
const TOP: f32 = 262.0;
const DY: f32 = 37.0;
const DX: f32 = 34.0;
const MAX_BALLS: usize = 12;

struct Ball {
    rights: [bool; ROWS],
    started: Instant,
    bet: u32,
    risk: usize,
    bucket: usize,
    rows_heard: usize,
    ticket: Ticket,
}

impl Ball {
    /// Where the ball is `t` seconds after it was dropped, and whether it has landed.
    fn at(&self, t: f32) -> (f32, f32, bool) {
        let mid = W as f32 / 2.0;
        // Points: the drop, then each peg it hits (just above it), then its bucket.
        let point = |i: usize| -> (f32, f32) {
            if i == 0 {
                return (mid, TOP - 70.0);
            }
            let r = i - 1; // the row it hits
            let rights = self.rights[..r.min(ROWS)].iter().filter(|&&b| b).count() as f32;
            let x = mid + (rights - r as f32 / 2.0) * DX;
            if r >= ROWS {
                (x, TOP + ROWS as f32 * DY + 22.0)
            } else {
                (x, TOP + r as f32 * DY - 13.0)
            }
        };
        let seg = (t / HOP).max(0.0);
        let i = seg.floor() as usize;
        if i >= ROWS + 1 {
            let (x, y) = point(ROWS + 1);
            return (x, y, true);
        }
        let s = seg - i as f32;
        let (x0, y0) = point(i);
        let (x1, y1) = point(i + 1);
        let hop = if i == 0 { 0.0 } else { 15.0 };
        let ease = if i == 0 { s * s } else { s };
        (x0 + (x1 - x0) * s, y0 + (y1 - y0) * ease - hop * 4.0 * s * (1.0 - s), false)
    }
}

pub(super) struct Plinko {
    pub(super) bet_i: usize,
    risk: usize,
    balls: Vec<Ball>,
    /// The last landings (multiplier, win), newest first, and when each bucket last lit.
    recent: Vec<(f32, u32)>,
    lit: [Option<Instant>; ROWS + 1],
    message: String,
    message_colour: [u8; 4],
    pub(super) drops: u32,
    /// Landings' labels rising from their buckets: (bucket, text, colour, when).
    floats: Vec<(usize, String, [u8; 4], Instant)>,
    rng_pitch: u32,
    /// The board's clock (the edge buckets' shimmer).
    born: Instant,
}

impl Plinko {
    pub(super) fn new() -> Plinko {
        Plinko {
            bet_i: 3,
            risk: 1,
            balls: Vec::new(),
            recent: Vec::new(),
            lit: [None; ROWS + 1],
            message: "Drop your balls (A)".into(),
            message_colour: GREY,
            drops: 0,
            floats: Vec::new(),
            rng_pitch: 0x9E37,
            born: Instant::now(),
        }
    }

    pub(super) fn busy(&self) -> bool {
        !self.balls.is_empty()
    }

    /// One tick while the game is on screen (`keys`); answers true to go back to the lobby.
    pub(super) fn input(&mut self, k: &Keys, rng: &mut Rng, cash: &mut Option<i64>) -> bool {
        if k.b {
            sound::play(Snd::UiBack, 0.5, 0.0);
            return true;
        }
        bet_keys(k, &mut self.bet_i, k.down, k.up);
        if k.left || k.right {
            if self.busy() {
                self.message = "Let your balls land first".into();
                self.message_colour = GREY;
                sound::play(Snd::Denied, 0.45, 0.0);
            } else {
                let to = if k.right { (self.risk + 1).min(2) } else { self.risk.saturating_sub(1) };
                if to != self.risk {
                    self.risk = to;
                    sound::play(Snd::UiMove, 0.5, 0.0);
                }
            }
        }
        if k.a {
            if self.balls.len() >= MAX_BALLS {
                sound::play(Snd::Denied, 0.45, 0.0);
            } else {
                let bet = BETS[self.bet_i];
                // Each ball holds only what it can pay: the board's best bucket.
                let top = (TABLES[self.risk].iter().cloned().fold(0.0, f32::max) * bet as f32).ceil() as u32;
                match open_bet(bet, Some(top), "plinko", cash) {
                    Ok(ticket) => {
                        let mut rights = [false; ROWS];
                        for r in &mut rights {
                            *r = rng.below(2) == 1;
                        }
                        let bucket = rights.iter().filter(|&&b| b).count();
                        self.balls.push(Ball { rights, started: Instant::now(), bet, risk: self.risk, bucket, rows_heard: 0, ticket });
                        self.drops += 1;
                        sound::play(Snd::PlinkoDrop, 0.5, 0.0);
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

    /// Every tick, on screen or not: balls bounce and land, and landings pay.
    pub(super) fn tick(&mut self, on_screen: bool, cash: &mut Option<i64>) {
        self.floats.retain(|f| f.3.elapsed().as_secs_f32() < 1.1);
        let mut landed = Vec::new();
        for (i, b) in self.balls.iter_mut().enumerate() {
            let t = b.started.elapsed().as_secs_f32();
            let rows = ((t / HOP) as usize).min(ROWS + 1);
            while b.rows_heard < rows {
                b.rows_heard += 1;
                if on_screen && b.rows_heard >= 1 && b.rows_heard <= ROWS {
                    // Each peg a little different: higher toward the bottom, a touch of chance.
                    self.rng_pitch = self.rng_pitch.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let jitter = ((self.rng_pitch >> 16) % 100) as f32 / 100.0 * 0.12 - 0.06;
                    let (x, _, _) = b.at(t);
                    let rate = 0.85 + b.rows_heard as f32 * 0.035 + jitter;
                    sound::play_at(Snd::Peg, 0.22, ((x - W as f32 / 2.0) / 220.0).clamp(-0.8, 0.8), rate);
                }
            }
            if b.at(t).2 {
                landed.push(i);
            }
        }
        for i in landed.into_iter().rev() {
            let b = self.balls.remove(i);
            if stake_failed(b.ticket.id) {
                settle(b.ticket, 0, String::new(), cash);
                self.message = "Bet bounced. Like your checks.".into();
                self.message_colour = RED;
                continue;
            }
            let m = TABLES[b.risk][b.bucket];
            let full = (b.bet as f32 * m).floor() as u32;
            let win = settle(b.ticket, full, format!("plinko {m}x on {}", b.bet), cash);
            self.lit[b.bucket] = Some(Instant::now());
            self.recent.insert(0, (m, win));
            self.recent.truncate(5);
            let amount = if win > 0 { format!("+{}{}", money(f64::from(win)), if win < full { " (max win)" } else { "" }) } else { "$0".into() };
            let line = match m {
                m if m >= 10.0 => quip(&["BIG BALLS ENERGY  {}", "Absolute unit of a drop  {}", "Balls of steel  {}"], &amount),
                m if m >= 2.0 => quip(&["Nice balls  {}", "Now that's a drop  {}", "Ooh, bouncy  {}"], &amount),
                m if m >= 1.0 => quip(&["Not bad, not big  {}", "Average balls  {}", "Barely broke even  {}"], &amount),
                _ => quip(&["Shrinkage  {}", "Limp drop  {}", "Cold water, huh?  {}"], &amount),
            };
            self.message = format!("{m}x  {line}");
            // Only a profit looks like a win (1.0x is the bet back; under it, a loss).
            self.message_colour = if win > b.bet { GOLD } else { GREY };
            let colour = if m >= 10.0 { GOLD } else if win > b.bet { GREEN } else { GREY };
            self.floats.push((b.bucket, format!("{m}x"), colour, Instant::now()));
            if on_screen {
                let pan = ((b.bucket as f32 - ROWS as f32 / 2.0) / 7.0).clamp(-0.8, 0.8);
                sound::play(Snd::PlinkoLand, 0.45, pan);
                // 2x and up: the jingles are ScamDuel's (`scamduel_fx`); a small profit gets a coin.
                if win > b.bet && m < 2.0 {
                    sound::play(Snd::Coin, 0.45, pan);
                }
            }
        }
    }

    pub(super) fn cmds(&self, cash: Option<i64>, pad: bool, open: f32) -> Vec<Cmd> {
        let mut d = Draw { cmds: Vec::with_capacity(300), a: 1.0 };
        d.rect(0.0, 0.0, W as f32, H as f32, [6, 8, 16, 255]);
        d.a = open;
        top_bar(&mut d, "PLINKO", cash);
        // Risk chips.
        let (chip_w, chip_y) = (138.0, 140.0);
        for (i, name) in RISKS.iter().enumerate() {
            let x = 30.0 + i as f32 * (chip_w + 10.0);
            let hot = i == self.risk;
            d.rect(x, chip_y, chip_w, 44.0, if hot { GREEN } else { PANEL });
            let tw = slots::est(name, 20.0, true);
            d.bold(x + (chip_w - tw) / 2.0, chip_y + 10.0, *name, 20.0, if hot { [8, 20, 14, 255] } else { GREY });
        }
        // Pegs.
        let mid = W as f32 / 2.0;
        let peg = 11.0;
        for r in 0..ROWS {
            for k in 0..r + 3 {
                let x = mid + (k as f32 - (r + 2) as f32 / 2.0) * DX;
                let y = TOP + r as f32 * DY;
                d.image(x - peg / 2.0 * KX, y - peg / 2.0, peg * KX, peg, slots::SP_PEG, 1.0, [0.0; 4]);
            }
        }
        // Buckets, coloured hot at the edges.
        let by = TOP + ROWS as f32 * DY + 8.0;
        let table = &TABLES[self.risk];
        for (i, &m) in table.iter().enumerate() {
            let x = mid + (i as f32 - ROWS as f32 / 2.0) * DX - DX / 2.0 + 2.0;
            let edge = (i as f32 - ROWS as f32 / 2.0).abs() / (ROWS as f32 / 2.0);
            let c = [255, (215.0 - 160.0 * edge) as u8, (70.0 - 30.0 * edge) as u8, 255];
            // A hit bucket bounces: down, then back up past its place, then settles.
            let lift = self.lit[i].map_or(0.0, |t| {
                let e = t.elapsed().as_secs_f32();
                if e < 0.5 { (e * 22.0).sin() * 9.0 * (1.0 - e / 0.5) } else { 0.0 }
            });
            let glow = self.lit[i].map_or(0.0, |t| (1.0 - t.elapsed().as_secs_f32() / 0.6).max(0.0));
            if glow > 0.0 {
                let gs = 90.0;
                d.image(x + (DX - 4.0) / 2.0 - gs / 2.0 * KX, by + 20.0 - gs / 2.0, gs * KX, gs, slots::SP_GLOW, glow, [0.0; 4]);
                d.rect(x - 3.0, by + lift - 3.0, DX + 2.0, 46.0, slots::fade(WHITE, glow * 0.7));
            }
            d.rect(x, by + lift, DX - 4.0, 40.0, c);
            // The jackpot buckets shimmer: a light band sweeping down them now and then.
            if m >= 10.0 {
                let ph = (self.born.elapsed().as_secs_f32() * 0.9 + i as f32 * 0.13).fract();
                if ph < 0.4 {
                    let sy = by + lift + ph / 0.4 * 40.0;
                    d.rect(x, (sy - 5.0).max(by + lift), DX - 4.0, 8.0, slots::fade(WHITE, 0.45 * (1.0 - ph / 0.4)));
                }
            }
            let label = if m >= 10.0 { format!("{m}") } else { format!("{m:.1}") };
            let size = if label.len() >= 4 { 12.0 } else { 14.0 };
            let tw = slots::est(&label, size, true);
            d.bold(x + (DX - 4.0 - tw) / 2.0, by + lift + 12.0, label, size, [30, 10, 10, 255]);
        }
        // Landings' labels, rising and fading (a win's pops in big first).
        for (bucket, text, colour, at) in &self.floats {
            let t = at.elapsed().as_secs_f32();
            let x = mid + (*bucket as f32 - ROWS as f32 / 2.0) * DX;
            let pop = if *colour == GREY { 1.0 } else { 1.0 + 0.5 * (1.0 - t / 0.25).max(0.0) };
            let size = if *colour == GOLD { 30.0 } else if *colour == GREEN { 22.0 } else { 17.0 } * pop;
            let tw = slots::est(text, size, true);
            let a = (1.0 - (t - 0.6).max(0.0) / 0.5).clamp(0.0, 1.0);
            d.bold(x - tw / 2.0, by - 34.0 - t * 60.0, text.clone(), size, slots::fade(*colour, a));
        }
        // Balls: the pegs each has just hit flash, and a fading trail follows it.
        let ball = 20.0;
        for b in &self.balls {
            let t = b.started.elapsed().as_secs_f32();
            let hit = (t / HOP).floor() as usize; // pegs hit so far
            for r in 0..hit.min(ROWS) {
                let since = t - (r + 1) as f32 * HOP;
                if (0.0..0.3).contains(&since) {
                    let (px, _, _) = b.at((r + 1) as f32 * HOP);
                    let py = TOP + r as f32 * DY;
                    let a = 1.0 - since / 0.3;
                    let gs = 34.0;
                    d.image(px - gs / 2.0 * KX, py - gs / 2.0, gs * KX, gs, slots::SP_GLOW, a * 0.9, [0.0; 4]);
                    let ps = peg * (1.0 + 0.6 * a);
                    d.image(px - ps / 2.0 * KX, py - ps / 2.0, ps * KX, ps, slots::SP_PEG, 1.0, [0.0; 4]);
                }
            }
            for k in (1..=5).rev() {
                let (tx, ty, _) = b.at((t - k as f32 * 0.018).max(0.0));
                let s = ball * (1.0 - k as f32 * 0.12);
                d.image(tx - s / 2.0 * KX, ty - s / 2.0, s * KX, s, slots::SP_BALL, 0.35 * (1.0 - k as f32 / 6.0), [0.0; 4]);
            }
            let (x, y, _) = b.at(t);
            d.image(x - ball / 2.0 * KX, y - ball / 2.0, ball * KX, ball, slots::SP_BALL, 1.0, [0.0; 4]);
        }
        // Meters and the last landings.
        let my = by + 62.0;
        let hw = (W as f32 - 60.0 - 12.0) / 2.0;
        meter(&mut d, 30.0, my, hw, "BET", &money(f64::from(BETS[self.bet_i])), WHITE);
        max_tag(&mut d, 30.0, my, hw, BETS[self.bet_i], cash, None, false);
        let last = self.recent.first().map_or("-".into(), |&(_, w)| if w > 0 { money(f64::from(w)) } else { "$0".into() });
        meter(&mut d, 30.0 + hw + 12.0, my, hw, "LAST WIN", &last, if self.recent.first().is_some_and(|r| r.0 > 1.0) { GOLD } else { WHITE });
        d.centred(mid, my + 92.0, &self.message, 24.0, self.message_colour);
        if pad {
            controls(&mut d, &[(&[(slots::SP_A, 1.0)], "Drop"), (&[(slots::SP_LB, 1.5), (slots::SP_RB, 1.5)], "Bet"), (&[(slots::SP_DPAD_LEFT, 1.0), (slots::SP_DPAD_RIGHT, 1.0)], "Risk"), (&[(slots::SP_B, 1.0)], "Back")]);
        } else {
            controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], "Drop"), (&[(slots::SP_KEY_LEFT, 1.0), (slots::SP_KEY_RIGHT, 1.0)], "Risk"), (&[(slots::SP_KEYCAP, 1.0)], "Up/Down Bet")]);
        }
        d.cmds
    }
}

// ---------------------------------------------------------------- Rocket

/// How fast the multiplier climbs: e^(RATE t) (2x at about 5.8 s, 10x at about 19 s).
const RATE: f64 = 0.12;
const CRASH_MAX: f64 = 1000.0;
/// Seconds after a crash before A launches again.
const RELAUNCH_AFTER: f32 = 1.5;

/// Where a round's rocket blows up: P(crash >= m) = 0.99 / m, so cashing out at any m pays back 99%.
pub(super) fn crash_point(u: f64) -> f64 {
    let c = (0.99 / (1.0 - u)).min(CRASH_MAX);
    ((c * 100.0).floor() / 100.0).max(1.0)
}

fn multiplier(t: f32) -> f64 {
    ((RATE * f64::from(t)).exp() * 100.0).floor() / 100.0
}

/// Seconds the rocket takes to reach `m`.
fn time_to(m: f64) -> f32 {
    (m.ln() / RATE) as f32
}

enum Phase {
    Ready,
    Flying { started: Instant, crash: f64, bet: u32, cashed: Option<f64>, engine: u32, ticket: Ticket },
    Crashed { crash: f64, at: Instant, bet: u32, cashed: Option<f64> },
}

/// A test's crash point for the next round (hundredths; 0: none).
pub(super) static FORCE_CRASH: AtomicU32 = AtomicU32::new(0);

pub(super) struct Rocket {
    pub(super) bet_i: usize,
    /// The last whole multiplier rung (a ping each).
    rung: u32,
    phase: Phase,
    history: Vec<f64>,
    message: String,
    message_colour: [u8; 4],
    pub(super) rounds: u32,
    /// When this round cashed out (the stamp pops in), and when the next heartbeat is due (seconds into the round).
    cashed_at: Option<Instant>,
    next_beat: f32,
}

impl Rocket {
    pub(super) fn new() -> Rocket {
        Rocket { bet_i: 3, rung: 1, phase: Phase::Ready, history: Vec::new(), message: String::new(), message_colour: GREY, rounds: 0, cashed_at: None, next_beat: 0.6 }
    }

    /// A round in the air that has not cashed out.
    pub(super) fn at_stake(&self) -> bool {
        matches!(self.phase, Phase::Flying { cashed: None, .. })
    }

    fn cash_out(&mut self, why: &str, cash: &mut Option<i64>) {
        if let Phase::Flying { started, bet, cashed, ticket, .. } = &mut self.phase
            && cashed.is_none()
        {
            let m = multiplier(started.elapsed().as_secs_f32());
            *cashed = Some(m);
            if stake_failed(ticket.id) {
                settle(*ticket, 0, String::new(), cash);
                self.message = "Bet bounced. Like your checks.".into();
                self.message_colour = RED;
                sound::play(Snd::Denied, 0.6, 0.0);
                return;
            }
            let win = settle(*ticket, (f64::from(*bet) * m).floor() as u32, format!("rocket cash out at {m:.2}x on {bet} ({why})"), cash);
            // What was paid (a win held to the max win pays less than the multiplier says).
            let m = (f64::from(win) / f64::from(*bet)).min(m);
            *cashed = Some(m);
            self.message = quip(&["Pulled out at {}", "Out safe at {}. Responsible.", "Cashed out at {}. Smart move."], &format!("{m:.2}x  +{}", money(f64::from(win))));
            self.message_colour = if win > *bet { GOLD } else { GREY };
            self.cashed_at = Some(Instant::now());
            sound::play(Snd::CashOut, 0.75, 0.0);
        }
    }

    /// Back on the Rocket screen: a round still in the air gets its engine sound back (closing the app stops all sounds).
    pub(super) fn resume_sound(&mut self) {
        if let Phase::Flying { engine, .. } = &mut self.phase {
            sound::stop(*engine);
            *engine = sound::play_loop(Snd::RocketLoop, 0.0, 0.0);
        }
    }

    /// The app is going away: a round still at stake cashes out now (the player can't watch it).
    pub(super) fn leave(&mut self, cash: &mut Option<i64>) {
        self.cash_out("left the app", cash);
    }

    /// One tick on screen; answers true to go back to the lobby.
    pub(super) fn input(&mut self, k: &Keys, rng: &mut Rng, cash: &mut Option<i64>) -> bool {
        if k.b {
            if self.at_stake() {
                self.message = "Pull out first (A)!".into();
                self.message_colour = RED;
                sound::play(Snd::Denied, 0.5, 0.0);
                slots::log("scamduel rocket: back refused while at stake");
            } else {
                sound::play(Snd::UiBack, 0.5, 0.0);
                return true;
            }
        }
        let flying = matches!(self.phase, Phase::Flying { .. });
        if !flying {
            bet_keys(k, &mut self.bet_i, k.left || k.down, k.right || k.up);
        }
        if k.a {
            match &self.phase {
                Phase::Flying { cashed: None, .. } => self.cash_out("pressed", cash),
                Phase::Flying { .. } => {}
                // A late "cash out" press right after the crash must not bet again.
                Phase::Crashed { at, .. } if at.elapsed().as_secs_f32() < RELAUNCH_AFTER => {}
                _ => {
                    let bet = BETS[self.bet_i];
                    match open_bet(bet, None, "rocket", cash) {
                        Ok(ticket) => {
                            let forced = FORCE_CRASH.swap(0, Ordering::AcqRel);
                            let crash = if forced > 0 { f64::from(forced) / 100.0 } else { crash_point(rng.unit()) };
                            slots::log(&format!("scamduel rocket: round {} (crashes at {crash:.2}x{})", self.rounds + 1, if forced > 0 { ", set by a test" } else { "" }));
                            let engine = sound::play_loop(Snd::RocketLoop, 0.0, 0.0);
                            sound::play(Snd::RocketLaunch, 0.75, 0.0);
                            self.rung = 1;
                            self.cashed_at = None;
                            self.next_beat = 0.6;
                            self.phase = Phase::Flying { started: Instant::now(), crash, bet, cashed: None, engine, ticket };
                            self.rounds += 1;
                            self.message.clear();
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

    /// Every tick: the rocket climbs (the engine louder and higher, a ping at each whole multiplier) and blows up.
    pub(super) fn tick(&mut self, on_screen: bool, cash: &mut Option<i64>) {
        // At the bet's max win it cashes out by itself (the house's limit, stated when the bet was placed).
        if let Phase::Flying { started, bet, cashed: None, ticket, .. } = &self.phase
            && f64::from(*bet) * multiplier(started.elapsed().as_secs_f32()) >= f64::from(ticket.max_win)
        {
            let max = ticket.max_win;
            self.cash_out("reached the max win", cash);
            self.message = format!("Max win reached. Pulled out for you  +{}", money(f64::from(max)));
        }
        if let Phase::Flying { started, engine, .. } = &self.phase {
            let t = started.elapsed().as_secs_f32();
            let m = multiplier(t);
            let gain = if on_screen { 0.35 * (t / 0.8).min(1.0) } else { 0.0 };
            sound::tune(*engine, gain, (1.0 + (m.ln() as f32) * 0.22).min(1.9));
            // A heartbeat while your money is up there, quicker the higher it gets.
            if on_screen && self.at_stake() && t >= self.next_beat {
                let k = ((m.ln() / 10f64.ln()) as f32).clamp(0.0, 1.0);
                sound::play_at(Snd::Heartbeat, 0.35 + 0.3 * k, 0.0, 1.0 + 0.25 * k);
                self.next_beat = t + 0.95 - 0.6 * k;
            }
            let rung = m.floor() as u32;
            if rung > self.rung {
                self.rung = rung;
                if on_screen {
                    sound::play_at(Snd::Milestone, 0.4, 0.0, (1.0 + (rung as f32 - 2.0) * 0.06).min(1.6));
                }
            }
        }
        if let Phase::Flying { started, crash, bet, cashed, engine, ticket } = &self.phase
            && multiplier(started.elapsed().as_secs_f32()) >= *crash
        {
            let (crash, bet, cashed, ticket) = (*crash, *bet, *cashed, *ticket);
            if cashed.is_none() {
                settle(ticket, 0, String::new(), cash);
            }
            sound::stop(*engine);
            if on_screen {
                sound::play(Snd::RocketBoom, 0.85, 0.0);
            }
            slots::log(&format!("scamduel rocket: crashed at {crash:.2}x (bet {bet}, cashed {cashed:?})"));
            self.history.insert(0, crash);
            self.history.truncate(6);
            if cashed.is_none() {
                self.message = quip(&["Blew it too soon. -{}", "Should've pulled out. -{}", "It popped. You flopped. -{}", "Premature combustion. -{}"], &money(f64::from(bet)));
                self.message_colour = RED;
            }
            self.phase = Phase::Crashed { crash, at: Instant::now(), bet, cashed };
        }
    }

    pub(super) fn cmds(&self, cash: Option<i64>, pad: bool, open: f32, pulse: f32) -> Vec<Cmd> {
        let mut d = Draw { cmds: Vec::with_capacity(300), a: 1.0 };
        d.rect(0.0, 0.0, W as f32, H as f32, [6, 8, 16, 255]);
        d.a = open;
        top_bar(&mut d, "ROCKET", cash);
        // History chips.
        let mut hx = 30.0;
        d.text(30.0, 136.0, "LAST ROUNDS", 13.0, GREY);
        for &h in &self.history {
            let s = format!("{h:.2}x");
            let w = slots::est(&s, 17.0, true) + 20.0;
            // Pills by how high it went: red under 2x, green, gold from 10x.
            let c = if h >= 10.0 { GOLD } else if h >= 2.0 { GREEN } else { RED };
            d.rect(hx, 156.0, w, 32.0, PANEL);
            d.rect(hx, 156.0, w, 32.0, slots::fade(c, 0.16));
            d.rect(hx, 185.0, w, 3.0, slots::fade(c, 0.8));
            d.bold(hx + 10.0, 162.0, s, 17.0, c);
            hx += w + 8.0;
        }
        // The graph.
        // A shake for half a second after a crash.
        let shake = match &self.phase {
            Phase::Crashed { at, .. } => {
                let e = at.elapsed().as_secs_f32();
                if e < 0.5 { (1.0 - e / 0.5) * 7.0 * (e * 90.0).sin() } else { 0.0 }
            }
            _ => 0.0,
        };
        let (gx, gy, gw, gh) = (30.0 + shake, 206.0 + shake * 0.6, W as f32 - 60.0, 420.0);
        d.rect(gx, gy, gw, gh, [16, 20, 38, 255]);
        // Stars drifting past (faster while flying).
        let drift = match &self.phase {
            Phase::Flying { started, .. } => started.elapsed().as_secs_f32() * (1.0 + started.elapsed().as_secs_f32() * 0.15) * 40.0,
            _ => 0.0,
        };
        for k in 0..36u32 {
            let h1 = k.wrapping_mul(2_654_435_761);
            let sx = (h1 % 1000) as f32 / 1000.0;
            let sy = ((h1 >> 10) % 1000) as f32 / 1000.0;
            let depth = 0.4 + ((h1 >> 20) % 100) as f32 / 160.0;
            let x = gx + 4.0 + ((sx * gw - drift * depth).rem_euclid(gw - 8.0));
            let y = gy + 4.0 + ((sy * gh + drift * depth * 0.6).rem_euclid(gh - 8.0));
            let sz = 1.5 + depth * 1.5;
            // Faster, and the stars stretch into streaks.
            let speed = match &self.phase {
                Phase::Flying { started, .. } => (started.elapsed().as_secs_f32() * 0.6).min(14.0),
                _ => 0.0,
            };
            let len = sz + speed * depth * 3.0;
            d.rect(x, y, len.min(gx + gw - x - 2.0).max(sz), sz, slots::fade(WHITE, 0.25 + depth * 0.35));
        }
        let (t, m, crashed, cashed) = match &self.phase {
            Phase::Ready => (0.0, 1.0, false, None),
            Phase::Flying { started, cashed, .. } => {
                let t = started.elapsed().as_secs_f32();
                (t, multiplier(t), false, *cashed)
            }
            Phase::Crashed { crash, cashed, .. } => (time_to(*crash), *crash, true, *cashed),
        };
        let t_max = (t * 1.15).max(8.0);
        let m_max = (m * 1.2).max(2.0);
        let px = |tt: f32| gx + 18.0 + tt / t_max * (gw - 36.0);
        let py = |mm: f64| gy + gh - 20.0 - ((mm - 1.0) / (m_max - 1.0)) as f32 * (gh - 60.0);
        // Grid lines at round multipliers.
        let step = if m_max <= 3.0 { 0.5 } else if m_max <= 8.0 { 1.0 } else if m_max <= 30.0 { 5.0 } else { (m_max / 5.0).round() };
        let mut g = 1.0 + step;
        while g < m_max {
            let y = py(g);
            d.rect(gx, y, gw, 1.0, [40, 48, 80, 255]);
            d.text(gx + 6.0, y - 18.0, format!("{g}x"), 13.0, [100, 110, 150, 255]);
            g += step;
        }
        let colour = if crashed { RED } else { GREEN };
        if t > 0.0 {
            let n = 90;
            for i in 0..=n {
                let tt = t * i as f32 / n as f32;
                let mm = (RATE * f64::from(tt)).exp();
                let (x, y) = (px(tt), py(mm));
                d.rect(x, y, (gw - 36.0) / n as f32 * (t / t_max) + 1.0, gy + gh - 20.0 - y, slots::fade(colour, 0.12));
                d.rect(x - 2.5, y - 2.5, 5.0, 5.0, colour);
            }
            if let Some(c) = cashed
                && c <= m
            {
                let (x, y) = (px(time_to(c)), py(c));
                d.rect(x - 6.0, y - 6.0, 12.0, 12.0, GOLD);
            }
        }
        // The rocket (or the bang) at the tip.
        let (x, y) = (px(t), py(m));
        if crashed {
            let s = 120.0;
            d.image(x - s / 2.0 * KX, y - s / 2.0, s * KX, s, slots::SP_BOOM, 1.0, [0.0; 4]);
        } else {
            let s = 110.0;
            let sprite = if matches!(self.phase, Phase::Flying { .. }) && pulse > 0.5 { slots::SP_ROCKET_BURN1 } else if matches!(self.phase, Phase::Flying { .. }) { slots::SP_ROCKET_BURN2 } else { slots::SP_ROCKET };
            d.image(x - s / 2.0 * KX, y - s / 2.0, s * KX, s, sprite, 1.0, [0.0; 4]);
        }
        // The big number.
        let mid = W as f32 / 2.0;
        match &self.phase {
            Phase::Ready => {
                d.centred(mid, gy + 150.0, "Ready?", 60.0, WHITE);
                d.centred(mid, gy + 225.0, "Press A to get it up", 22.0, GREY);
            }
            Phase::Flying { .. } => {
                // The number grows and heats up as it climbs: white, green from 2x, gold from 5x, pink from 10x.
                let heat = if cashed.is_some() { GOLD } else if m >= 10.0 { [255, 110, 200, 255] } else if m >= 5.0 { GOLD } else if m >= 2.0 { GREEN } else { WHITE };
                let size = (72.0 + (m.ln() as f32) * 14.0).min(104.0) * (1.0 + 0.03 * pulse);
                d.centred(mid, gy + 150.0 - size * 0.15, &format!("{m:.2}x"), size, heat);
            }
            Phase::Crashed { at, cashed: lost, .. } => {
                if lost.is_none() {
                    // You were still in: the graph goes dark and the number is crossed out.
                    let e = (at.elapsed().as_secs_f32() / 0.4).min(1.0);
                    d.rect(gx, gy, gw, gh, [6, 8, 16, (120.0 * e) as u8]);
                }
                d.centred(mid, gy + 120.0, "BOOM", 30.0, RED);
                d.centred(mid, gy + 160.0, &format!("{m:.2}x"), 72.0, RED);
                if lost.is_none() {
                    let tw = slots::est(&format!("{m:.2}x"), 72.0, true);
                    d.rect(mid - tw / 2.0 - 8.0, gy + 160.0 + 44.0, tw + 16.0, 5.0, slots::fade(RED, 0.9));
                }
                // The lockout as a bar filling up, then the way on.
                let f = (at.elapsed().as_secs_f32() / RELAUNCH_AFTER).min(1.0);
                if f < 1.0 {
                    d.rect(mid - 80.0, gy + 260.0, 160.0, 6.0, [40, 48, 80, 255]);
                    d.rect(mid - 80.0, gy + 260.0, 160.0 * f, 6.0, GREY);
                } else {
                    d.centred(mid, gy + 252.0, "Press A to go again, hot shot", 20.0, GREY);
                }
            }
        }
        // A profitable cash-out's stamp, top of the graph: pops in, then stays for the round.
        if let (Some(cm), Some(at)) = (cashed, self.cashed_at)
            && cm > 1.0
            && !matches!(self.phase, Phase::Ready)
        {
            let e = at.elapsed().as_secs_f32();
            let k = 1.0 + 0.35 * (1.0 - e / 0.2).max(0.0);
            let bet = match &self.phase {
                Phase::Flying { bet, .. } | Phase::Crashed { bet, .. } => *bet,
                Phase::Ready => 0,
            };
            let line = format!("{cm:.2}x  +{}", money((f64::from(bet) * cm).floor()));
            let (sw, sh) = (300.0 * k, 74.0 * k);
            let (sx, sy) = (mid - sw / 2.0, gy + 18.0);
            d.rect(sx, sy, sw, sh, [10, 40, 26, 235]);
            d.rect(sx, sy, sw, 3.0, GREEN);
            d.rect(sx, sy + sh - 3.0, sw, 3.0, GREEN);
            d.centred(mid, sy + 8.0 * k, "CASHED OUT", 20.0 * k, GREEN);
            d.centred(mid, sy + 34.0 * k, &line, 26.0 * k, WHITE);
        }
        // Meters.
        let my = gy + gh + 22.0;
        let hw = (W as f32 - 60.0 - 12.0) / 2.0;
        let bet = match &self.phase {
            Phase::Flying { bet, .. } | Phase::Crashed { bet, .. } => *bet,
            Phase::Ready => BETS[self.bet_i],
        };
        meter(&mut d, 30.0, my, hw, "BET", &money(f64::from(bet)), WHITE);
        let held = match &self.phase {
            Phase::Flying { ticket, cashed: None, .. } => Some(ticket.max_win),
            _ => None,
        };
        max_tag(&mut d, 30.0, my, hw, BETS[self.bet_i], cash, held, false);
        let (label, value, c) = match (&self.phase, cashed) {
            (Phase::Flying { .. }, None) => ("CASH OUT NOW", money(f64::from(bet) * m), GREEN),
            (_, Some(cm)) if !matches!(self.phase, Phase::Ready) => ("YOU WON", money(f64::from(bet) * cm), GOLD),
            _ => ("CASH OUT", "-".to_string(), WHITE),
        };
        meter(&mut d, 30.0 + hw + 12.0, my, hw, label, &value, c);
        if !self.message.is_empty() {
            d.centred(mid, my + 96.0, &self.message, 24.0, self.message_colour);
        }
        if !matches!(self.phase, Phase::Flying { .. }) && BETS[self.bet_i] != bet {
            d.centred(mid, my + 132.0, &format!("Next bet {}", money(f64::from(BETS[self.bet_i]))), 18.0, GREY);
        }
        let a_label = match &self.phase {
            Phase::Flying { cashed: None, .. } => "Cash out",
            Phase::Flying { .. } => "Wait",
            Phase::Crashed { at, .. } if at.elapsed().as_secs_f32() < RELAUNCH_AFTER => "Wait",
            _ => "Launch",
        };
        if pad {
            controls(&mut d, &[(&[(slots::SP_A, 1.0)], a_label), (&[(slots::SP_LB, 1.5), (slots::SP_RB, 1.5)], "Bet"), (&[(slots::SP_B, 1.0)], "Back")]);
        } else {
            controls(&mut d, &[(&[(slots::SP_KEYCAP, 1.0)], a_label), (&[(slots::SP_KEY_LEFT, 1.0), (slots::SP_KEY_RIGHT, 1.0)], "Bet"), (&[(slots::SP_KEYCAP, 1.0)], "Back")]);
        }
        d.cmds
    }

    /// For previews: a round in the air at `t` seconds (crashing at `crash`), or just crashed.
    #[cfg(test)]
    pub(super) fn preview(&mut self, t: f32, crash: f64, crashed: bool) {
        self.history = vec![1.24, 3.80, 1.00, 12.47, 1.92, 2.05];
        let started = Instant::now() - std::time::Duration::from_secs_f32(t);
        self.phase = if crashed {
            self.message = "Premature combustion. -$100".into();
            self.message_colour = RED;
            Phase::Crashed { crash, at: Instant::now(), bet: 100, cashed: None }
        } else {
            Phase::Flying { started, crash, bet: 100, cashed: None, engine: 0, ticket: Ticket { id: 0, bet: 100, max_win: 20_000 } }
        };
    }

    /// For previews: cashed out at `cm` while still flying at `t` seconds.
    #[cfg(test)]
    pub(super) fn preview_cashed(&mut self, t: f32, cm: f64) {
        self.preview(t, 50.0, false);
        if let Phase::Flying { cashed, .. } = &mut self.phase {
            *cashed = Some(cm);
        }
        self.cashed_at = Some(Instant::now() - std::time::Duration::from_secs_f32(0.5));
        self.message = format!("Pulled out at {cm:.2}x  +$225");
        self.message_colour = GOLD;
    }
}

#[cfg(test)]
impl Plinko {
    pub(super) fn preview(&mut self) {
        let mut rng = Rng::new();
        for k in 0..6 {
            let mut rights = [false; ROWS];
            for r in &mut rights {
                *r = rng.below(2) == 1;
            }
            let bucket = rights.iter().filter(|&&b| b).count();
            let started = Instant::now() - std::time::Duration::from_secs_f32(0.2 + k as f32 * 0.27);
            self.balls.push(Ball { rights, started, bet: 100, risk: 1, bucket, rows_heard: 0, ticket: Ticket::default() });
        }
        self.recent = vec![(4.0, 400)];
        self.message = "4x  Now that's a drop  +$400".into();
        self.message_colour = GOLD;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plinko_tables_pay_back_99() {
        let total = 4096.0;
        for t in TABLES {
            let mut back = 0.0;
            let mut ways = 1.0f64;
            for (k, m) in t.iter().enumerate() {
                if k > 0 {
                    ways = ways * (ROWS + 1 - k) as f64 / k as f64;
                }
                back += ways / total * f64::from(*m);
            }
            assert!((0.985..0.995).contains(&back), "{back}");
        }
    }

    #[test]
    fn the_rocket_pays_back_99_wherever_you_cash_out() {
        let mut rng = Rng::new();
        let n = 400_000;
        let crashes: Vec<f64> = (0..n).map(|_| crash_point(rng.unit())).collect();
        for target in [1.5, 2.0, 5.0] {
            let won = crashes.iter().filter(|&&c| c >= target).count() as f64 * target;
            let back = won / n as f64;
            assert!((0.96..1.02).contains(&back), "cash out at {target}: {back}");
        }
        assert!(crashes.iter().all(|&c| (1.0..=CRASH_MAX).contains(&c)));
    }

    #[test]
    fn a_ball_lands_in_its_bucket() {
        let b = Ball { rights: [true; ROWS], started: Instant::now(), bet: 1, risk: 0, bucket: ROWS, rows_heard: 0, ticket: Ticket::default() };
        let (x, _, done) = b.at(HOP * (ROWS as f32 + 1.5));
        assert!(done);
        assert!((x - (W as f32 / 2.0 + ROWS as f32 / 2.0 * DX)).abs() < 0.01);
        assert_eq!(money(1234567.0), "$1,234,567");
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn max_win_and_daily_limit() {
        set_profit(0);
        ledger().reserved = 0;
        // Room in the pocket: $20,000 cap, $15,000 cash, $1,000 bet -> up to $6,000 back.
        assert_eq!(max_win_for(1000, Some(15_000)), Ok(6_000));
        // A bet in play holds its max win: the next one gets less.
        ledger().reserved = 2_000;
        assert_eq!(max_win_for(1000, Some(15_000)), Ok(4_000));
        ledger().reserved = 0;
        // A full pocket: refused (it could only hand the bet back).
        assert!(max_win_for(1000, Some(20_000)).is_err());
        // The day's profit: $24,500 won today leaves $500 of profit (plus the stake back).
        set_profit(24_500);
        assert_eq!(max_win_for(1000, Some(1_000)), Ok(1_500));
        set_profit(25_000);
        assert!(max_win_for(1000, Some(1_000)).is_err());
        assert_eq!(day_left(), 0);
        // Not enough cash and unknown cash: refused.
        set_profit(0);
        assert!(max_win_for(1000, Some(500)).is_err());
        assert!(max_win_for(1000, None).is_err());
        // Plinko holds one ball's best bucket, not the whole pocket's room: a second
        // $100 ball on Medium (33x, $3,300 held) still drops with $2,654 in hand.
        ledger().reserved = 3_300;
        assert!(max_win_for(100, Some(2_554)).is_ok());
        ledger().reserved = 0;
    }
}
