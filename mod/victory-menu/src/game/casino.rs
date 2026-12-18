//! Casino: slot machines.
//!
//! A slot machine is an object in the world ([`super::casino_world`]: spawned
//! by the test command `casino place`, a game model chosen in the settings),
//! or a bare spot from `casino_stations.txt` (`x y z` a line). Walk up to one:
//! a help box shows "Press [button] to play Slots", with the icon of the device
//! last used (Xbox pad by default). Pressing it zooms the camera onto the
//! machine (a scripted camera blend), holds the player still, hides every
//! input from the game, and opens the machine's full screen: three reels,
//! the cash, the bet and the last win, played with the pad (A spin, LB/RB or
//! D-pad left/right bet, B leave) or the keyboard (Enter/Space spin, arrow
//! keys bet, Backspace/Esc leave). The stake is taken from the game's own cash
//! and wins are paid through the game's own payment ([`super::wallet`]).
//!
//! Settings (`casino_settings.txt`): `input = both|keyboard|controller`,
//! `key = N`, `button = dpad_right` (the "play" prompt's inputs), `stake = 100`
//! (the first bet), `model = <game model name>` (the machine `casino place` spawns),
//! `screen_height = 1.2` (metres above the machine's base the camera looks at).
//!
//! The art (symbols, button icons, header) is drawn by `art/make_casino_art.py`
//! and built into the DLL; the overlay paints it ([`crate::overlay`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::casino_sound::{self as sound, Snd};
use super::casino_world::{self as world, Thing};
use crate::overlay::{self, Cmd, Sprite};

/// Reach of a bare station: horizontal metres, and height difference.
const REACH: f32 = 1.6;
const REACH_Z: f32 = 2.5;
/// Reach of a machine's front spot.
const MACHINE_REACH: f32 = 1.3;
/// The thread's step (about 30 a second).
const STEP: Duration = Duration::from_millis(33);
/// Camera blend in and out.
const ZOOM_IN_MS: u32 = 900;
const ZOOM_OUT_MS: u32 = 700;
/// The screen starts powering on this far through the zoom in (0..1), and powers off in this many seconds.
const POWER_FROM: f32 = 0.4;
const POWER_OFF_S: f32 = 0.4;
/// A reel's thunk plays this far through its turn: it has all but stopped by then (its easing).
pub(super) const LAND_AT: f32 = 0.62;
/// The bets the player steps through.
pub(super) const BETS: [u32; 7] = [10, 25, 50, 100, 250, 500, 1000];

/// The reels' symbols, with how often each comes up (out of 16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sym {
    Cherry,
    Lemon,
    Bell,
    Bar,
    Seven,
}

const WEIGHTS: [(Sym, u32); 5] = [(Sym::Cherry, 5), (Sym::Lemon, 5), (Sym::Bell, 3), (Sym::Bar, 2), (Sym::Seven, 1)];

impl Sym {
    pub(super) fn name(self) -> &'static str {
        match self {
            Sym::Cherry => "CHERRY",
            Sym::Lemon => "LEMON",
            Sym::Bell => "BELL",
            Sym::Bar => "BAR",
            Sym::Seven => "SEVEN",
        }
    }
    pub(super) fn sprite(self) -> u16 {
        match self {
            Sym::Cherry => SP_CHERRY,
            Sym::Lemon => SP_LEMON,
            Sym::Bell => SP_BELL,
            Sym::Bar => SP_BAR,
            Sym::Seven => SP_SEVEN,
        }
    }
}

/// What three reels pay, as a multiple of the stake (0: nothing). About 91%
/// of stakes come back on average; about 27% of spins win (`tests`).
pub(crate) fn multiplier(r: [Sym; 3]) -> u32 {
    if r[0] == r[1] && r[1] == r[2] {
        return match r[0] {
            Sym::Seven => 50,
            Sym::Bar => 25,
            Sym::Bell => 12,
            Sym::Lemon | Sym::Cherry => 6,
        };
    }
    if r.iter().filter(|&&s| s == Sym::Cherry).count() == 2 { 2 } else { 0 }
}

/// A small xorshift64* generator, seeded from the clock (a game, not a bank).
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new() -> Rng {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let seed = (t.as_nanos() as u64) ^ ((&t as *const _ as u64).rotate_left(29)) ^ 0x9E37_79B9_7F4A_7C15;
        Rng(seed | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// 0..n without the modulo's bias.
    pub(super) fn below(&mut self, n: u32) -> u32 {
        let n = u64::from(n);
        let zone = u64::MAX - (u64::MAX % n);
        loop {
            let v = self.next();
            if v < zone {
                return (v % n) as u32;
            }
        }
    }
    /// Uniform in [0, 1).
    pub(super) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub(super) fn sym(&mut self) -> Sym {
        let total: u32 = WEIGHTS.iter().map(|w| w.1).sum();
        let mut k = self.below(total);
        for (s, w) in WEIGHTS {
            if k < w {
                return s;
            }
            k -= w;
        }
        Sym::Cherry
    }
}

// ---------------------------------------------------------------- settings

/// Which inputs open the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    Both,
    Keyboard,
    Controller,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub input: Use,
    pub key: u8,
    pub key_name: String,
    pub button: u16,
    pub button_name: String,
    pub stake: u32,
    pub model: String,
    pub screen_height: f32,
    pub sound: bool,
    pub volume: u32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            input: Use::Both,
            key: b'N',
            key_name: "N".into(),
            button: 0x0008,
            button_name: "D-pad Right".into(),
            stake: 100,
            model: "prop_am_arcade_game_01b".into(),
            screen_height: 1.2,
            sound: true,
            volume: 80,
        }
    }
}

/// An XInput button by name, with the name shown on screen.
fn button_of(name: &str) -> Option<(u16, &'static str)> {
    Some(match name.trim().to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
        "dpad_up" => (0x0001, "D-pad Up"),
        "dpad_down" => (0x0002, "D-pad Down"),
        "dpad_left" => (0x0004, "D-pad Left"),
        "dpad_right" => (0x0008, "D-pad Right"),
        "start" | "menu" => (0x0010, "Menu"),
        "back" | "view" => (0x0020, "View"),
        "ls" | "left_stick" => (0x0040, "Left stick click"),
        "rs" | "right_stick" => (0x0080, "Right stick click"),
        "lb" => (0x0100, "LB"),
        "rb" => (0x0200, "RB"),
        "a" => (0x1000, "A"),
        "b" => (0x2000, "B"),
        "x" => (0x4000, "X"),
        "y" => (0x8000, "Y"),
        _ => return None,
    })
}

/// A virtual key by name: a letter, a digit or F1-F12.
fn key_of(name: &str) -> Option<u8> {
    let n = name.trim().to_ascii_uppercase();
    let b = n.as_bytes();
    match b {
        [c] if c.is_ascii_alphanumeric() => Some(*c),
        [b'F', rest @ ..] if !rest.is_empty() => {
            let k: u8 = n[1..].parse().ok()?;
            (1..=12).contains(&k).then(|| 0x70 + k - 1)
        }
        _ => None,
    }
}

/// Reads `casino_settings.txt` text; unknown or bad lines keep the defaults.
pub(crate) fn parse_settings(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "input" => {
                s.input = match v.to_ascii_lowercase().as_str() {
                    "keyboard" | "kb" | "mnk" => Use::Keyboard,
                    "controller" | "pad" | "xbox" => Use::Controller,
                    _ => Use::Both,
                }
            }
            "key" => {
                if let Some(vk) = key_of(v) {
                    s.key = vk;
                    s.key_name = v.trim().to_ascii_uppercase();
                }
            }
            "button" => {
                if let Some((b, n)) = button_of(v) {
                    s.button = b;
                    s.button_name = n.into();
                }
            }
            "stake" => {
                if let Ok(n) = v.parse::<u32>() {
                    s.stake = n.clamp(1, 100_000);
                }
            }
            "model" => {
                if !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    s.model = v.to_ascii_lowercase();
                }
            }
            "screen_height" => {
                if let Ok(h) = v.parse::<f32>()
                    && (0.3..=3.0).contains(&h)
                {
                    s.screen_height = h;
                }
            }
            "sound" => s.sound = !matches!(v.to_ascii_lowercase().as_str(), "off" | "no" | "false" | "0"),
            "volume" => {
                if let Ok(n) = v.parse::<u32>() {
                    s.volume = n.min(100);
                }
            }
            _ => {}
        }
    }
    s
}

const SETTINGS_TEMPLATE: &str = "# Casino slot machine settings (read when the game starts, or by the test command `casino reload`).\n\
# input = both | keyboard | controller\n\
input = both\n\
# key: a letter, a digit or F1-F12 (N is not used by VIctory Bogdy's bindings)\n\
key = N\n\
# button: dpad_right, dpad_left, dpad_up, dpad_down, a, b, x, y, lb, rb, ls, rs, back, start\n\
# (it is hidden from the game only while you stand at a slot machine)\n\
button = dpad_right\n\
# stake: the first bet (LB/RB or the arrow keys change it at the machine)\n\
stake = 100\n\
# model: the game object `casino place` puts down as the machine\n\
model = prop_am_arcade_game_01b\n\
# screen_height: metres above the machine's base the camera looks at\n\
screen_height = 1.2\n\
# sound: on | off; volume: 0-100 (the machine's own sounds, besides the game's volume)\n\
sound = on\n\
volume = 80\n";

fn dir() -> PathBuf {
    crate::settings::dir()
}

fn load_settings() -> Settings {
    let path = dir().join("casino_settings.txt");
    match std::fs::read_to_string(&path) {
        Ok(t) => parse_settings(&t),
        Err(_) => {
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(&path, SETTINGS_TEMPLATE);
            Settings::default()
        }
    }
}

pub(crate) fn parse_stations(text: &str) -> Vec<[f32; 3]> {
    text.lines()
        .filter_map(|l| {
            let l = l.split('#').next()?.trim();
            let v: Vec<f32> = l.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).filter_map(|w| w.parse().ok()).collect();
            (v.len() == 3).then(|| [v[0], v[1], v[2]])
        })
        .collect()
}

fn load_stations() -> Vec<[f32; 3]> {
    std::fs::read_to_string(dir().join("casino_stations.txt")).map(|t| parse_stations(&t)).unwrap_or_default()
}

pub(super) fn log(line: &str) {
    use std::io::Write as _;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir().join("casino_log.txt")) {
        let _ = writeln!(f, "{t} {line}");
    }
}

// ---------------------------------------------------------------- sprites

pub(super) const SP_CHERRY: u16 = 0;
pub(super) const SP_LEMON: u16 = 1;
pub(super) const SP_BELL: u16 = 2;
pub(super) const SP_BAR: u16 = 3;
pub(super) const SP_SEVEN: u16 = 4;
pub(super) const SP_A: u16 = 5;
pub(super) const SP_B: u16 = 6;
pub(super) const SP_X: u16 = 7;
pub(super) const SP_Y: u16 = 8;
pub(super) const SP_LB: u16 = 9;
pub(super) const SP_RB: u16 = 10;
pub(super) const SP_DPAD_RIGHT: u16 = 11;
pub(super) const SP_DPAD_LEFT: u16 = 12;
pub(super) const SP_DPAD_UP: u16 = 13;
pub(super) const SP_DPAD_DOWN: u16 = 14;
pub(super) const SP_KEYCAP: u16 = 15;
pub(super) const SP_HEADER: u16 = 16;
pub(super) const SP_SHADE: u16 = 17;
pub(super) const SP_GLOW: u16 = 18;
pub(super) const SP_KEY_LEFT: u16 = 19;
pub(super) const SP_KEY_RIGHT: u16 = 20;
pub(super) const SP_APP_ICON: u16 = 21;
pub(super) const SP_RING: u16 = 22;
pub(super) const SP_PILL: u16 = 23;
pub(super) const SP_LOGO: u16 = 24;
pub(super) const SP_PEG: u16 = 25;
pub(super) const SP_BALL: u16 = 26;
pub(super) const SP_ROCKET: u16 = 27;
pub(super) const SP_ROCKET_BURN1: u16 = 28;
pub(super) const SP_ROCKET_BURN2: u16 = 29;
pub(super) const SP_BOOM: u16 = 30;
pub(super) const SP_PLINKO_ICON: u16 = 31;
pub(super) const SP_GEM: u16 = 32;
pub(super) const SP_MINE: u16 = 33;
pub(super) const SP_MINES_ICON: u16 = 34;
pub(super) const SP_ROULETTE_ICON: u16 = 35;
pub(super) const SP_CHIP: u16 = 36;
pub(super) const SP_COIN: u16 = 37;
pub(super) const SP_SPARKLE: u16 = 38;

macro_rules! art {
    ($name:literal) => {
        Sprite::from_bin(include_bytes!(concat!("../../assets/casino/", $name, ".bin")))
    };
}

pub(super) fn load_sprites() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        overlay::set_sprites(vec![
            art!("sym_cherry"),
            art!("sym_lemon"),
            art!("sym_bell"),
            art!("sym_bar"),
            art!("sym_seven"),
            art!("btn_a"),
            art!("btn_b"),
            art!("btn_x"),
            art!("btn_y"),
            art!("btn_lb"),
            art!("btn_rb"),
            art!("btn_dpad_right"),
            art!("btn_dpad_left"),
            art!("btn_dpad_up"),
            art!("btn_dpad_down"),
            art!("keycap"),
            art!("header"),
            art!("reel_shade"),
            art!("glow"),
            art!("key_left"),
            art!("key_right"),
            art!("app_icon"),
            art!("ring"),
            art!("pill"),
            art!("logo"),
            art!("peg"),
            art!("ball"),
            art!("rocket"),
            art!("rocket_burn1"),
            art!("rocket_burn2"),
            art!("boom"),
            art!("plinko_icon"),
            art!("gem"),
            art!("mine"),
            art!("mines_icon"),
            art!("roulette_icon"),
            art!("chip"),
            art!("coin"),
            art!("sparkle"),
        ]);
    });
}

fn button_sprite(b: u16) -> u16 {
    match b {
        0x0001 => SP_DPAD_UP,
        0x0002 => SP_DPAD_DOWN,
        0x0004 => SP_DPAD_LEFT,
        0x0008 => SP_DPAD_RIGHT,
        0x0100 => SP_LB,
        0x0200 => SP_RB,
        0x1000 => SP_A,
        0x2000 => SP_B,
        0x4000 => SP_X,
        0x8000 => SP_Y,
        _ => SP_A,
    }
}

// ---------------------------------------------------------------- test hooks

/// What a test asks the thread to do as if pressed.
const ASK_NONE: u8 = 0;
const ASK_USE: u8 = 1;
const ASK_SPIN: u8 = 2;
const ASK_BET_UP: u8 = 3;
const ASK_BET_DOWN: u8 = 4;
const ASK_LEAVE: u8 = 5;
const ASK_PLACE: u8 = 6;
const ASK_CLEAR: u8 = 7;
const ASK_LOOK: u8 = 8;
static ASK: AtomicU8 = AtomicU8::new(ASK_NONE);
static RELOAD: AtomicU8 = AtomicU8::new(0);
/// The picture's width over height, times 1000 (read by the thread every second).
static ASPECT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1778);
/// A test's choice of prompt device: 0 auto, 1 pad, 2 keyboard.
static FORCE_DEVICE: AtomicU8 = AtomicU8::new(0);

/// What the thread last saw, for the test commands.
#[derive(Clone, Debug, Default)]
struct Status {
    state: String,
    near: Option<usize>,
    machines: usize,
    stations: usize,
    last: String,
    spins: u32,
    staked: u64,
    paid: u64,
    bet: u32,
    paint_ms: f32,
}
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
/// The answer of the last `casino place`.
static PLACED: Mutex<Option<String>> = Mutex::new(None);

/// Test command `casino ...` (from `testcmd`).
pub(crate) fn command(words: &[&str]) -> Result<String, String> {
    match words.first().copied() {
        Some("add") => {
            let p = super::actions::position().ok_or("no position")?;
            use std::io::Write as _;
            let _ = std::fs::create_dir_all(dir());
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir().join("casino_stations.txt"))
                .map_err(|e| e.to_string())?;
            writeln!(f, "{:.2} {:.2} {:.2}", p[0], p[1], p[2]).map_err(|e| e.to_string())?;
            RELOAD.store(1, Ordering::Relaxed);
            Ok(format!("station added at {:.2} {:.2} {:.2}", p[0], p[1], p[2]))
        }
        // Test only: puts a machine (the settings' model, or the one named) in front of the player.
        Some("place") => {
            if let Some(m) = words.get(1) {
                *PLACE_MODEL.lock().unwrap_or_else(|e| e.into_inner()) = Some((*m).to_string());
            }
            *PLACED.lock().unwrap_or_else(|e| e.into_inner()) = None;
            ASK.store(ASK_PLACE, Ordering::Relaxed);
            let until = Instant::now() + Duration::from_secs(14);
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(r) = PLACED.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    return Ok(r);
                }
            }
            Err("the placing did not finish in time".into())
        }
        Some("clear") => {
            ASK.store(ASK_CLEAR, Ordering::Relaxed);
            Ok("machines cleared".into())
        }
        // Test only: which of a list of model names the game has (one a line in casino_model_names.txt).
        Some("models") => {
            let text = std::fs::read_to_string(dir().join("casino_model_names.txt")).map_err(|e| e.to_string())?;
            let names: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
            let asked = names.len();
            let mut found = Vec::new();
            for chunk in names.chunks(200) {
                found.extend(world::valid_models(chunk.to_vec())?);
            }
            let _ = std::fs::write(dir().join("casino_models_found.txt"), found.join("\n"));
            Ok(format!("{} of {asked} names are game models: {}", found.len(), found.join(" ")))
        }
        // Test only: pays `n` through the game's own payment call.
        Some("pay") => {
            let n: u32 = words.get(1).and_then(|w| w.parse().ok()).ok_or("casino pay <amount>")?;
            pay(n).map(|(a, f, b)| format!("filed {f}: game cash {a} -> {b}"))
        }
        // Test only: the inputs, as if pressed.
        Some("use") => ask(ASK_USE),
        Some("spin") => ask(ASK_SPIN),
        Some("betup") => ask(ASK_BET_UP),
        Some("betdown") => ask(ASK_BET_DOWN),
        Some("leave") => ask(ASK_LEAVE),
        // Test only: the camera on the nearest machine's screen, without the game screen (to judge a model).
        Some("look") => ask(ASK_LOOK),
        Some("unlook") => {
            world::camera_off(0)?;
            Ok("camera back".into())
        }
        Some("device") => {
            let v = match words.get(1).copied() {
                Some("pad") => 1,
                Some("keyboard") => 2,
                _ => 0,
            };
            FORCE_DEVICE.store(v, Ordering::Relaxed);
            Ok(format!("prompt device {v}"))
        }
        Some("reload") => {
            RELOAD.store(1, Ordering::Relaxed);
            Ok("settings and stations reloaded".into())
        }
        Some("status") | None => {
            let s = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
            let b = super::actions::casino_money(0, 0, Duration::from_secs(2));
            Ok(format!(
                "state {} game cash/bank {:?} near {:?} machines {} stations {} bet {} spins {} staked {} paid {} paint {:.1} ms sound started {} opened {} buffers {} error {} last: {}",
                s.state,
                b.map(|(c, _, bank)| (c, bank)),
                s.near,
                s.machines,
                s.stations,
                s.bet,
                s.spins,
                s.staked,
                s.paid,
                s.paint_ms,
                sound::STARTED.load(Ordering::Relaxed),
                sound::OPENED.load(Ordering::Relaxed),
                sound::PLAYED.load(Ordering::Relaxed),
                sound::ERROR.load(Ordering::Relaxed),
                s.last
            ))
        }
        Some(other) => Err(format!("casino add|place [model]|clear|models|use|spin|betup|betdown|leave|device|status|reload|pay, not {other}")),
    }
}

static PLACE_MODEL: Mutex<Option<String>> = Mutex::new(None);

fn ask(what: u8) -> Result<String, String> {
    ASK.store(what, Ordering::Relaxed);
    Ok("asked".into())
}

// ---------------------------------------------------------------- places

/// A machine in the world.
#[derive(Clone, Debug)]
struct Machine {
    thing: Thing,
    /// Unit vector (x, y) out of the machine's front: toward where the player stood when it was placed
    /// (the game's heading reads are not trusted for this).
    toward: [f32; 2],
}

impl Machine {
    /// Where the player stands to play: in front of the machine.
    fn front(&self) -> [f32; 3] {
        let f = self.toward;
        [self.thing.pos[0] + f[0] * 0.85, self.thing.pos[1] + f[1] * 0.85, self.thing.pos[2]]
    }
}

/// Where the player can play: a machine, or a bare station.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Machine(usize),
    Station(usize),
}

fn nearest(stations: &[[f32; 3]], p: [f32; 3]) -> Option<usize> {
    stations
        .iter()
        .enumerate()
        .map(|(i, s)| (i, ((s[0] - p[0]).powi(2) + (s[1] - p[1]).powi(2)).sqrt(), (s[2] - p[2]).abs()))
        .filter(|&(_, d, dz)| d <= REACH && dz <= REACH_Z)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _, _)| i)
}

fn nearest_machine(machines: &[Machine], p: [f32; 3]) -> Option<usize> {
    machines
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let f = m.front();
            (i, ((f[0] - p[0]).powi(2) + (f[1] - p[1]).powi(2)).sqrt(), (m.thing.pos[2] - p[2]).abs())
        })
        .filter(|&(_, d, dz)| d <= MACHINE_REACH && dz <= REACH_Z)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _, _)| i)
}

// ---------------------------------------------------------------- reels

/// One reel's strip and its turning.
#[derive(Clone, Debug)]
pub(super) struct Reel {
    strip: Vec<Sym>,
    /// Position in cells (fractional); the symbol under the pay line is strip[round(pos) % n].
    pub(super) pos: f32,
    from: f32,
    pub(super) to: f32,
    pub(super) stop_at: f32,
}

impl Reel {
    pub(super) fn new(rng: &mut Rng) -> Reel {
        // A strip with the symbols in the weights' proportions, shuffled.
        let mut strip: Vec<Sym> = WEIGHTS.iter().flat_map(|&(s, w)| std::iter::repeat_n(s, w as usize)).collect();
        for i in (1..strip.len()).rev() {
            let j = rng.below(i as u32 + 1) as usize;
            strip.swap(i, j);
        }
        Reel { strip, pos: 0.0, from: 0.0, to: 0.0, stop_at: 0.0 }
    }

    /// Plans a turn that lands on `result` at `stop_at` seconds, starting about `speed` cells a second.
    pub(super) fn plan(&mut self, result: Sym, stop_at: f32, speed: f32) {
        let n = self.strip.len() as f32;
        self.from = self.pos.rem_euclid(n);
        // An ease-out lands at the target; its start speed is about 3 x distance / time.
        let want = self.from + speed * stop_at / 3.0;
        let mut k = want.ceil();
        while self.strip[(k as usize) % self.strip.len()] != result {
            k += 1.0;
        }
        self.to = k;
        self.stop_at = stop_at;
    }

    /// The position `t` seconds into the spin (a small overshoot as it lands).
    pub(super) fn at(&self, t: f32) -> f32 {
        if t >= self.stop_at {
            return self.to;
        }
        let u = (t / self.stop_at).clamp(0.0, 1.0);
        // easeOutBack with a gentle overshoot.
        let (c1, c3) = (0.9f32, 1.9f32);
        let e = 1.0 + c3 * (u - 1.0).powi(3) + c1 * (u - 1.0).powi(2);
        self.from + (self.to - self.from) * e
    }

    pub(super) fn sym(&self, k: i64) -> Sym {
        self.strip[k.rem_euclid(self.strip.len() as i64) as usize]
    }
}

// ---------------------------------------------------------------- drawing

pub(super) const WHITE: [u8; 4] = [255, 255, 255, 255];
pub(super) const GREY: [u8; 4] = [175, 170, 190, 255];
pub(super) const GOLD: [u8; 4] = [255, 205, 90, 255];
const PINK: [u8; 4] = [255, 70, 190, 255];

pub(super) fn fade(c: [u8; 4], a: f32) -> [u8; 4] {
    [c[0], c[1], c[2], (f32::from(c[3]) * a.clamp(0.0, 1.0)) as u8]
}

struct Draw {
    cmds: Vec<Cmd>,
    a: f32,
    /// Added to every x: centres the machine on pictures wider than 16:9.
    dx: f32,
}

impl Draw {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Rect { x: x + self.dx, y, w, h, colour: fade(c, self.a) });
    }
    fn text(&mut self, x: f32, y: f32, s: impl Into<String>, size: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Text { x: x + self.dx, y, text: s.into(), size, colour: fade(c, self.a) });
    }
    fn bold(&mut self, x: f32, y: f32, s: impl Into<String>, size: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Bold { x: x + self.dx, y, text: s.into(), size, colour: fade(c, self.a) });
    }
    fn image(&mut self, x: f32, y: f32, w: f32, h: f32, sprite: u16, alpha: f32, clip: [f32; 4]) {
        let a = (alpha * self.a * 255.0).clamp(0.0, 255.0) as u8;
        let clip = if clip == [0.0; 4] { clip } else { [clip[0] + self.dx, clip[1], clip[2] + self.dx, clip[3]] };
        self.cmds.push(Cmd::Image { x: x + self.dx, y, w, h, sprite, alpha: a, clip });
    }
    /// A keyboard key: the keycap with its label.
    fn key(&mut self, x: f32, y: f32, size: f32, label: &str) {
        let w = if label.chars().count() > 1 { size * (0.45 + 0.42 * label.chars().count() as f32) } else { size };
        // The cap stretched wider for long labels.
        self.image(x, y, w, size, SP_KEYCAP, 1.0, [0.0; 4]);
        let ts = size * if label.chars().count() > 2 { 0.36 } else { 0.5 };
        let tw = ts * 0.58 * label.chars().count() as f32;
        self.bold(x + (w - tw) / 2.0, y + size * 0.12 + (size * 0.7 - ts) / 2.0, label, ts, [30, 30, 36, 255]);
    }
    fn key_width(size: f32, label: &str) -> f32 {
        if label.chars().count() > 1 { size * (0.45 + 0.42 * label.chars().count() as f32) } else { size }
    }
}

/// Text width estimate for layout (the overlay measures only when it paints).
pub(super) fn est(s: &str, size: f32, bold: bool) -> f32 {
    s.chars()
        .map(|c| match c {
            'i' | 'l' | '.' | ',' | '!' | '\'' | '|' | ':' => 0.28,
            ' ' => 0.3,
            'm' | 'w' | 'M' | 'W' => 0.85,
            'A'..='Z' | '$' | '0'..='9' => 0.62,
            _ => 0.47,
        })
        .sum::<f32>()
        * size
        * if bold { 1.06 } else { 1.0 }
}

/// The device the prompts show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Device {
    Pad,
    Keyboard,
}

/// The help box in the top-left corner (the game's own place for them).
fn draw_prompt(settings: &Settings, device: Device, bet: u32, a: f32) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::new(), a, dx: 0.0 };
    let (x, y) = (48.0, 48.0);
    let line = "to play Slots";
    let size = 26.0;
    let icon = 46.0;
    let pad = device == Device::Pad && settings.input != Use::Keyboard || settings.input == Use::Controller;
    let icon_w = if pad {
        if matches!(settings.button, 0x0100 | 0x0200) { icon * 1.5 } else { icon }
    } else {
        Draw::key_width(icon, &settings.key_name)
    };
    let w = 28.0 + est("Press", size, false) + 12.0 + icon_w + 12.0 + est(line, size, false) + 28.0;
    let w = w.max(380.0);
    d.rect(x, y, w, 104.0, [0, 0, 0, 200]);
    let mut cx = x + 24.0;
    d.text(cx, y + 18.0, "Press", size, WHITE);
    cx += est("Press", size, false) + 12.0;
    if pad {
        d.image(cx, y + 9.0, icon_w, icon, button_sprite(settings.button), 1.0, [0.0; 4]);
    } else {
        d.key(cx, y + 9.0, icon, &settings.key_name);
    }
    cx += icon_w + 12.0;
    d.text(cx, y + 18.0, line, size, WHITE);
    d.text(x + 24.0, y + 64.0, format!("Bet ${bet} a spin"), 21.0, GREY);
    d.cmds
}

/// The machine's full screen.
struct Screen<'a> {
    reels: &'a [Reel; 3],
    t: Option<f32>,
    bet: u32,
    cash: Option<i64>,
    win: u32,
    shown_win: u32,
    message: &'a str,
    message_colour: [u8; 4],
    win_line: bool,
    pulse: f32,
    device: Device,
}

const PX: f32 = 460.0; // the cabinet's place and size, 1080-line pixels
const PY: f32 = 96.0;
const PW: f32 = 1000.0;
const PH: f32 = 950.0;
const CELL: f32 = 168.0;
const SYM: f32 = 150.0;

/// How far right the machine's screen moves to sit in the middle of a picture `aspect` wide.
fn screen_dx(aspect: f32) -> f32 {
    ((1080.0 * aspect - 1920.0) / 2.0).max(-PX + 8.0)
}

/// The screen as it powers on or off, `p` 0 (off) .. 1 (on), like an old monitor:
/// a bright line grows across, opens into the dark screen, and the picture comes up out of the dark.
fn power_cmds(full: Vec<Cmd>, p: f32, aspect: f32) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::new(), a: 1.0, dx: screen_dx(aspect) };
    let ease = |x: f32| 1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3);
    let (cx, cy) = (PX + PW / 2.0, PY + PH / 2.0);
    let line = [255, 200, 240, 255];
    if p <= 0.0 {
        return Vec::new();
    }
    if p < 0.25 {
        let w = PW * ease(p / 0.25);
        d.rect(cx - w / 2.0, cy - 10.0, w, 20.0, [255, 80, 200, 60]);
        d.rect(cx - w / 2.0, cy - 2.0, w, 4.0, line);
        return d.cmds;
    }
    if p < 0.55 {
        let h = 4.0 + (PH - 4.0) * ease((p - 0.25) / 0.3);
        let y = cy - h / 2.0;
        d.rect(PX - 3.0, y - 3.0, PW + 6.0, h + 6.0, [255, 110, 215, 255]);
        d.rect(PX, y, PW, h, [16, 10, 30, 255]);
        d.rect(PX, y, PW, 3.0, line);
        d.rect(PX, y + h - 3.0, PW, 3.0, line);
        return d.cmds;
    }
    let mut cmds = full;
    let dark = (1.0 - (p - 0.55) / 0.45).clamp(0.0, 1.0).powf(1.5);
    if dark > 0.0 {
        d.rect(PX, PY, PW, PH, [0, 0, 0, (dark * 235.0) as u8]);
        cmds.extend(d.cmds);
    }
    cmds
}

fn draw_screen(s: &Screen, a: f32, aspect: f32) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::with_capacity(160), a, dx: screen_dx(aspect) };
    // Cabinet: neon edge, dark body.
    d.rect(PX - 6.0, PY - 6.0, PW + 12.0, PH + 12.0, [255, 60, 190, 120]);
    d.rect(PX - 3.0, PY - 3.0, PW + 6.0, PH + 6.0, [255, 110, 215, 255]);
    d.rect(PX, PY, PW, PH, [16, 10, 30, 255]);
    d.rect(PX, PY, PW, 150.0, [30, 14, 52, 255]);
    d.image(PX + (PW - 560.0) / 2.0, PY + 8.0, 560.0, 125.0, SP_HEADER, 1.0, [0.0; 4]);
    // Reel window.
    let (wx, wy, ww, wh) = (PX + 80.0, PY + 175.0, PW - 160.0, 3.0 * CELL - 70.0);
    d.rect(wx - 14.0, wy - 14.0, ww + 28.0, wh + 28.0, [200, 150, 40, 255]);
    d.rect(wx - 8.0, wy - 8.0, ww + 16.0, wh + 16.0, [60, 40, 10, 255]);
    let gap = 12.0;
    let rw = (ww - 2.0 * gap) / 3.0;
    let mid = wy + wh / 2.0;
    for (i, reel) in s.reels.iter().enumerate() {
        let rx = wx + i as f32 * (rw + gap);
        d.rect(rx, wy, rw, wh, [250, 246, 236, 255]);
        let clip = [rx, wy, rx + rw, wy + wh];
        let pos = match s.t {
            Some(t) => reel.at(t),
            None => reel.pos,
        };
        let speed = match s.t {
            Some(t) if t < reel.stop_at => ((reel.at(t + 0.02) - reel.at(t)) / 0.02).abs(),
            _ => 0.0,
        };
        let base = pos.floor() as i64;
        for k in base - 2..=base + 2 {
            // Reels turn downward: higher cells come in from the top.
            let y = mid - (k as f32 - pos) * CELL - SYM / 2.0;
            let sym = reel.sym(k);
            let blur = (speed / 25.0).clamp(0.0, 1.0);
            let x = rx + (rw - SYM) / 2.0;
            if blur > 0.15 {
                for g in [-0.22f32, 0.22] {
                    d.image(x, y + g * CELL * blur, SYM, SYM, sym.sprite(), 0.25 * blur, clip);
                }
            }
            let on_line = s.win_line && k as f32 == pos;
            if on_line {
                let p = 0.55 + 0.45 * s.pulse;
                d.image(x - 40.0, y - 40.0, SYM + 80.0, SYM + 80.0, SP_GLOW, p, clip);
            }
            d.image(x, y, SYM, SYM, sym.sprite(), 1.0 - 0.45 * blur, clip);
        }
        // Drum shading.
        d.image(rx, wy, rw, wh, SP_SHADE, 1.0, clip);
    }
    // Pay line and its markers.
    let line_c = if s.win_line { fade(GOLD, 0.6 + 0.4 * s.pulse) } else { [255, 80, 120, 200] };
    d.rect(wx - 8.0, mid - 2.0, ww + 16.0, 4.0, line_c);
    d.rect(wx - 34.0, mid - 12.0, 20.0, 24.0, line_c);
    d.rect(wx + ww + 14.0, mid - 12.0, 20.0, 24.0, line_c);
    // Meters.
    let my = wy + wh + 36.0;
    let meters = [
        ("CASH", s.cash.map_or("...".to_string(), |c| format!("${c}"))),
        ("BET", format!("${}", s.bet)),
        ("WIN", if s.shown_win > 0 { format!("${}", s.shown_win) } else { "-".into() }),
    ];
    let mw = (PW - 160.0 - 2.0 * 20.0) / 3.0;
    for (i, (label, value)) in meters.iter().enumerate() {
        let mx = PX + 80.0 + i as f32 * (mw + 20.0);
        d.rect(mx, my, mw, 84.0, [0, 0, 0, 170]);
        d.rect(mx, my, mw, 3.0, if i == 2 && s.win > 0 { GOLD } else { [255, 70, 190, 200] });
        d.text(mx + 16.0, my + 10.0, *label, 18.0, GREY);
        let colour = if i == 2 && s.win > 0 { GOLD } else { WHITE };
        d.bold(mx + 16.0, my + 34.0, value.clone(), 34.0, colour);
    }
    // Message.
    let msg_size = if s.win > 0 { 44.0 } else { 30.0 };
    let mx = PX + (PW - est(s.message, msg_size, true)) / 2.0;
    d.bold(mx, my + 98.0, s.message, msg_size, s.message_colour);
    // Pay table: icons with their multiples.
    let ty = my + 160.0;
    let table: [(Sym, &str); 5] = [(Sym::Seven, "50x"), (Sym::Bar, "25x"), (Sym::Bell, "12x"), (Sym::Lemon, "6x"), (Sym::Cherry, "6x")];
    let cw = (PW - 160.0) / 6.0;
    for (i, (sym, m)) in table.iter().enumerate() {
        let cx = PX + 80.0 + i as f32 * cw;
        for j in 0..3 {
            d.image(cx + j as f32 * 25.0, ty, 34.0, 34.0, sym.sprite(), 1.0, [0.0; 4]);
        }
        d.bold(cx + 92.0, ty + 5.0, *m, 20.0, GOLD);
    }
    let cx = PX + 80.0 + 5.0 * cw;
    d.image(cx, ty, 34.0, 34.0, SP_CHERRY, 1.0, [0.0; 4]);
    d.image(cx + 25.0, ty, 34.0, 34.0, SP_CHERRY, 1.0, [0.0; 4]);
    d.bold(cx + 68.0, ty + 5.0, "2x", 20.0, GOLD);
    // Controls, as the device in use shows them.
    let by = PY + PH - 58.0;
    d.rect(PX, by - 12.0, PW, 70.0, [0, 0, 0, 150]);
    let mut bx = PX + 40.0;
    let icon = 40.0;
    let item = |d: &mut Draw, bx: &mut f32, icons: &[Ico], label: &str| {
        for ic in icons {
            match ic {
                Ico::Pad(sp, w) => {
                    d.image(*bx, by, icon * w, icon, *sp, 1.0, [0.0; 4]);
                    *bx += icon * w + 6.0;
                }
                Ico::Key(l) => {
                    d.key(*bx, by, icon, l);
                    *bx += Draw::key_width(icon, l) + 6.0;
                }
            }
        }
        d.text(*bx + 4.0, by + 7.0, label, 22.0, WHITE);
        *bx += est(label, 22.0, false) + 44.0;
    };
    match s.device {
        Device::Pad => {
            item(&mut d, &mut bx, &[Ico::Pad(SP_A, 1.0)], "Spin");
            item(&mut d, &mut bx, &[Ico::Pad(SP_LB, 1.5), Ico::Pad(SP_RB, 1.5)], "Change bet");
            item(&mut d, &mut bx, &[Ico::Pad(SP_B, 1.0)], "Leave");
        }
        Device::Keyboard => {
            item(&mut d, &mut bx, &[Ico::Key("SPACE")], "Spin");
            item(&mut d, &mut bx, &[Ico::Pad(SP_KEY_LEFT, 1.0), Ico::Pad(SP_KEY_RIGHT, 1.0)], "Change bet");
            item(&mut d, &mut bx, &[Ico::Key("ESC")], "Leave");
        }
    }
    let _ = PINK;
    d.cmds
}

enum Ico {
    Pad(u16, f32),
    Key(&'static str),
}

// ---------------------------------------------------------------- the thread

/// Where the machine is being played.
#[derive(Debug)]
enum Mode {
    Free,
    Entering(Instant),
    Playing,
    Leaving(Instant),
}

/// A spin in progress.
struct Spin {
    started: Instant,
    result: [Sym; 3],
    win: u32,
    bet: u32,
}

/// Starts the casino thread (once).
pub(crate) fn start() {
    let _ = std::thread::Builder::new().name("casino-slots".into()).spawn(run);
}

/// Pad buttons and keys as the machine screen reads them.
const PAD_A: u16 = 0x1000;
const PAD_B: u16 = 0x2000;
const PAD_LB: u16 = 0x0100;
const PAD_RB: u16 = 0x0200;
const PAD_LEFT: u16 = 0x0004;
const PAD_RIGHT: u16 = 0x0008;
const VK_BACK: u8 = 0x08;
const VK_RETURN: u8 = 0x0D;
const VK_ESCAPE: u8 = 0x1B;
const VK_SPACE: u8 = 0x20;
const VK_LEFT: u8 = 0x25;
const VK_RIGHT: u8 = 0x27;
/// Keys that mean "the keyboard is in use" (movement and the like).
const ACTIVE_KEYS: [u8; 8] = [b'W', b'A', b'S', b'D', VK_SPACE, VK_RETURN, b'E', b'F'];

fn run() {
    load_sprites();
    let mut settings = load_settings();
    let mut stations = load_stations();
    let mut machines: Vec<Machine> = Vec::new();
    log(&format!("casino started: {} station(s), input {:?}, key {}, button {}, stake {}, model {}", stations.len(), settings.input, settings.key_name, settings.button_name, settings.stake, settings.model));
    let mut rng = Rng::new();
    let mut pads = crate::poll::Pads::default();
    let mut reels = [Reel::new(&mut rng), Reel::new(&mut rng), Reel::new(&mut rng)];
    let mut mode = Mode::Free;
    let mut bet_i = BETS.iter().position(|&b| b >= settings.stake).unwrap_or(3);
    let mut spin: Option<Spin> = None;
    let mut status = Status::default();
    let mut drawn = false;
    let mut cash: Option<i64> = None;
    let mut cash_at = Instant::now() - Duration::from_secs(5);
    let mut device = Device::Pad;
    let (mut pad_was, mut keys_was) = (0u16, [false; 256]);
    let mut message = String::from("Good luck!");
    let mut message_colour = WHITE;
    let mut last_win: (u32, Instant) = (0, Instant::now());
    let mut win_line = false;
    let started = Instant::now();
    // Sounds: whether the power-on played, the reels' loops and which reels have landed, coins ticked, the last spot.
    sound::set(settings.sound, settings.volume);
    let mut powered = false;
    let mut reel_ids = [0u32; 3];
    let mut landed = [true; 3];
    let mut coins = 10u32;
    let mut was_near = false;
    loop {
        std::thread::sleep(STEP);
        if RELOAD.swap(0, Ordering::Relaxed) != 0 {
            settings = load_settings();
            stations = load_stations();
            sound::set(settings.sound, settings.volume);
            log(&format!("reloaded: {} station(s), input {:?}, model {}", stations.len(), settings.input, settings.model));
        }
        let me = super::actions::position();
        let spot = me.and_then(|p| nearest_machine(&machines, p).map(Spot::Machine).or_else(|| nearest(&stations, p).map(Spot::Station)));
        status.near = spot.map(|s| match s {
            Spot::Machine(i) | Spot::Station(i) => i,
        });
        status.machines = machines.len();
        status.stations = stations.len();

        // Inputs: edges, with the game's window in front (tests ask through ASK).
        let focused = crate::poll::focused();
        let (pad_now, moved) = if focused { pads.state() } else { (0, false) };
        let pressed_pad = |b: u16| pad_now & b != 0 && pad_was & b == 0;
        let mut keys_now = [false; 256];
        for vk in [settings.key, VK_BACK, VK_RETURN, VK_ESCAPE, VK_SPACE, VK_LEFT, VK_RIGHT].into_iter().chain(ACTIVE_KEYS) {
            keys_now[vk as usize] = focused && crate::poll::down(vk);
        }
        let pressed_key = |vk: u8| keys_now[vk as usize] && !keys_was[vk as usize];
        match FORCE_DEVICE.load(Ordering::Relaxed) {
            1 => device = Device::Pad,
            2 => device = Device::Keyboard,
            _ => {
                if pad_now != 0 || moved {
                    device = Device::Pad;
                } else if ACTIVE_KEYS.iter().chain(&[settings.key, VK_LEFT, VK_RIGHT, VK_ESCAPE]).any(|&k| keys_now[k as usize]) {
                    device = Device::Keyboard;
                }
            }
        }
        let ask = ASK.swap(ASK_NONE, Ordering::Relaxed);
        let pad_on = settings.input != Use::Keyboard;
        let key_on = settings.input != Use::Controller;
        let want_use = ask == ASK_USE || (pad_on && pressed_pad(settings.button)) || (key_on && pressed_key(settings.key));
        let want_spin = ask == ASK_SPIN || pressed_pad(PAD_A) || pressed_key(VK_SPACE) || pressed_key(VK_RETURN);
        let want_up = ask == ASK_BET_UP || pressed_pad(PAD_RB) || pressed_pad(PAD_RIGHT) || pressed_key(VK_RIGHT);
        let want_down = ask == ASK_BET_DOWN || pressed_pad(PAD_LB) || pressed_pad(PAD_LEFT) || pressed_key(VK_LEFT);
        let want_leave = ask == ASK_LEAVE || pressed_pad(PAD_B) || pressed_key(VK_BACK) || pressed_key(VK_ESCAPE);
        pad_was = pad_now;
        keys_was = keys_now;

        // Test: place or clear machines.
        if ask == ASK_PLACE {
            let model = PLACE_MODEL.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_else(|| settings.model.clone());
            let answer = match place(&model) {
                Ok(m) => {
                    let line = format!("placed {model} at {:.2} {:.2} {:.2} heading {:.1}", m.thing.pos[0], m.thing.pos[1], m.thing.pos[2], m.thing.heading);
                    machines.push(m);
                    line
                }
                Err(e) => format!("could not place {model}: {e}"),
            };
            log(&answer);
            *PLACED.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
        }
        if ask == ASK_LOOK
            && let Some(m) = machines.last()
        {
            let (from, to) = machine_camera(m, settings.screen_height);
            if let Err(e) = world::camera_to(from, to, 42.0, 0) {
                log(&format!("look: {e}"));
            }
        }
        if ask == ASK_CLEAR {
            for m in machines.drain(..) {
                let _ = world::delete(m.thing);
            }
        }

        // Cash, from the game's own getter, about once a second while it is shown.
        if !matches!(mode, Mode::Free) || spot.is_some() {
            if cash_at.elapsed() >= Duration::from_secs(1) && spin.is_none() {
                cash_at = Instant::now();
                ASPECT.store((crate::poll::aspect().clamp(1.0, 4.0) * 1000.0) as u32, Ordering::Relaxed);
                if let Ok((c, _, _)) = super::actions::casino_money(0, 0, Duration::from_millis(500)) {
                    cash = Some(c);
                }
            }
        }

        // The modes.
        let bet = BETS[bet_i];
        status.bet = bet;
        match mode {
            Mode::Free => {
                // The prompt's own inputs are hidden from the game at a machine.
                let at = spot.is_some();
                crate::knobs::CASINO_PAD_HIDE.store(if at && pad_on { settings.button } else { 0 }, Ordering::Relaxed);
                crate::knobs::CASINO_KEY_HIDE.store(if at && key_on { settings.key } else { 0 }, Ordering::Relaxed);
                if at && !was_near {
                    sound::play(Snd::Prompt, 0.5, 0.0);
                }
                if let Some(s) = spot
                    && want_use
                {
                    log(&format!("use {s:?}"));
                    crate::knobs::CASINO_BLOCK_ALL.store(true, Ordering::Relaxed);
                    let _ = world::freeze_player(true);
                    let cam = match s {
                        Spot::Machine(i) => {
                            let m = &machines[i];
                            Some(machine_camera(m, settings.screen_height))
                        }
                        Spot::Station(_) => world::player().ok().map(|(p, h)| {
                            let f = world::facing(h);
                            ([p[0] - f[0] * 0.3, p[1] - f[1] * 0.3, p[2] + 0.65], [p[0] + f[0] * 1.2, p[1] + f[1] * 1.2, p[2] + 0.5])
                        }),
                    };
                    if let Some((from, to)) = cam
                        && let Err(e) = world::camera_to(from, to, 42.0, ZOOM_IN_MS)
                    {
                        log(&format!("camera: {e}"));
                    }
                    message = "Good luck!".into();
                    message_colour = WHITE;
                    win_line = false;
                    powered = false;
                    mode = Mode::Entering(Instant::now());
                }
            }
            Mode::Entering(t0) => {
                if !powered && t0.elapsed().as_secs_f32() >= POWER_FROM * ZOOM_IN_MS as f32 / 1000.0 {
                    powered = true;
                    sound::play(Snd::PowerOn, 0.8, 0.0);
                }
                if t0.elapsed() >= Duration::from_millis(u64::from(ZOOM_IN_MS)) {
                    mode = Mode::Playing;
                }
            }
            Mode::Playing => {
                if spin.is_none() {
                    if want_up {
                        if bet_i + 1 < BETS.len() {
                            bet_i += 1;
                            sound::play(Snd::ClickUp, 0.7, 0.0);
                        } else {
                            sound::play(Snd::Denied, 0.5, 0.0);
                        }
                    }
                    if want_down {
                        if bet_i > 0 {
                            bet_i -= 1;
                            sound::play(Snd::ClickDown, 0.7, 0.0);
                        } else {
                            sound::play(Snd::Denied, 0.5, 0.0);
                        }
                    }
                }
                let bet = BETS[bet_i];
                status.bet = bet;
                if want_leave && spin.is_none() {
                    log("leave");
                    sound::stop_all();
                    sound::play(Snd::PowerOff, 0.8, 0.0);
                    let _ = world::camera_off(ZOOM_OUT_MS);
                    mode = Mode::Leaving(Instant::now());
                } else if want_spin && spin.is_none() {
                    match take_stake(bet) {
                        Ok((before, after)) => {
                            let result = [rng.sym(), rng.sym(), rng.sym()];
                            let win = multiplier(result) * bet;
                            for (i, r) in reels.iter_mut().enumerate() {
                                r.plan(result[i], 1.0 + 0.38 * i as f32, 26.0);
                            }
                            status.spins += 1;
                            status.staked += u64::from(bet);
                            log(&format!("spin: bet {bet} game cash {before} -> {after}"));
                            cash = Some(after);
                            spin = Some(Spin { started: Instant::now(), result, win, bet });
                            sound::play(Snd::SpinStart, 0.8, 0.0);
                            for (i, pan) in [-0.55f32, 0.0, 0.55].into_iter().enumerate() {
                                reel_ids[i] = sound::play_loop(Snd::ReelLoop, 0.55, pan);
                            }
                            landed = [false; 3];
                            message = "".into();
                            win_line = false;
                            last_win = (0, Instant::now());
                        }
                        Err(e) => {
                            log(&format!("no spin: {e}"));
                            status.last = e.clone();
                            message = e;
                            message_colour = [255, 120, 120, 255];
                            sound::play(Snd::Denied, 0.7, 0.0);
                        }
                    }
                }
            }
            Mode::Leaving(t0) => {
                if t0.elapsed() >= Duration::from_millis(u64::from(ZOOM_OUT_MS)) {
                    let _ = world::freeze_player(false);
                    crate::knobs::CASINO_BLOCK_ALL.store(false, Ordering::Relaxed);
                    mode = Mode::Free;
                }
            }
        }

        // Reels landing: each stops its loop with a thunk from its own side.
        if let Some(s) = &spin {
            let t = s.started.elapsed().as_secs_f32();
            for i in 0..3 {
                if !landed[i] && t >= reels[i].stop_at * LAND_AT {
                    landed[i] = true;
                    sound::stop(reel_ids[i]);
                    sound::play(Snd::ReelStop, 0.9, [-0.55, 0.0, 0.55][i]);
                }
            }
        }

        // A spin ends: pay, show the result.
        if let Some(s) = &spin
            && s.started.elapsed().as_secs_f32() >= reels[2].stop_at + 0.15
        {
            for r in reels.iter_mut() {
                r.pos = r.to;
            }
            let names = s.result.map(|r| r.name()).join(" ");
            if s.win > 0 {
                match pay(s.win) {
                    Ok((a, filed, b)) => {
                        status.paid += filed as u64;
                        log(&format!("win {} on {names}: filed {filed}, game cash {a} -> {b}", s.win));
                        cash = Some(b);
                        message = if filed < i64::from(s.win) {
                            format!("WIN ${}  (pocket full: ${filed} paid)", s.win)
                        } else if s.win >= s.bet * 10 {
                            format!("BIG WIN  ${}", s.win)
                        } else {
                            format!("WIN  ${}", s.win)
                        };
                        message_colour = GOLD;
                        win_line = true;
                        last_win = (s.win, Instant::now());
                        sound::play(if s.win >= s.bet * 10 { Snd::WinBig } else { Snd::WinSmall }, 0.8, 0.0);
                        coins = 0;
                    }
                    Err(e) => {
                        log(&format!("win {} on {names} NOT PAID: {e}", s.win));
                        message = format!("Win ${} could not be paid", s.win);
                        message_colour = [255, 120, 120, 255];
                    }
                }
            } else {
                log(&format!("lose on {names}"));
                message = "No win. Spin again!".into();
                message_colour = GREY;
            }
            status.last = format!("{message} ({names})");
            spin = None;
        }

        // Coins tick while the win meter counts up (ten over its second).
        if last_win.0 > 0 && coins < 10 && last_win.1.elapsed().as_secs_f32() >= coins as f32 * 0.1 {
            coins += 1;
            sound::play(Snd::Coin, 0.35, ((coins % 3) as f32 - 1.0) * 0.3);
        }
        was_near = matches!(mode, Mode::Free) && spot.is_some() || !matches!(mode, Mode::Free);

        // Draw.
        let now_s = started.elapsed().as_secs_f32();
        let aspect = ASPECT.load(Ordering::Relaxed) as f32 / 1000.0;
        let cmds = match mode {
            Mode::Free => spot.map(|_| draw_prompt(&settings, device, BETS[bet_i], 1.0)),
            Mode::Entering(t0) => {
                // The screen powers on over the zoom's second half.
                let u = t0.elapsed().as_secs_f32() / (ZOOM_IN_MS as f32 / 1000.0);
                let p = ((u - POWER_FROM) / (1.0 - POWER_FROM)).clamp(0.0, 1.0);
                let full = screen_cmds(&reels, None, BETS[bet_i], cash, 0, 0, &message, message_colour, false, now_s, device, 1.0);
                Some(power_cmds(full, p, aspect))
            }
            Mode::Playing => {
                let t = spin.as_ref().map(|s| s.started.elapsed().as_secs_f32());
                let win = if last_win.0 > 0 { last_win.0 } else { 0 };
                // The win meter counts up over a second.
                let shown = if win > 0 { (win as f32 * (last_win.1.elapsed().as_secs_f32() / 1.0).min(1.0)) as u32 } else { 0 };
                let msg = if spin.is_some() { "" } else { message.as_str() };
                Some(screen_cmds(&reels, t, BETS[bet_i], cash, win, shown, msg, message_colour, win_line, now_s, device, 1.0))
            }
            Mode::Leaving(t0) => {
                let p = 1.0 - (t0.elapsed().as_secs_f32() / POWER_OFF_S).clamp(0.0, 1.0);
                let full = screen_cmds(&reels, None, BETS[bet_i], cash, 0, 0, &message, message_colour, false, now_s, device, 1.0);
                let c = power_cmds(full, p, aspect);
                (!c.is_empty()).then_some(c)
            }
        };
        status.state = format!("{:?}", mode).split(['(', ' ']).next().unwrap_or("").to_string();
        match cmds {
            Some(c) => {
                let t = Instant::now();
                overlay::publish(&c);
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                status.paint_ms = status.paint_ms * 0.9 + ms * 0.1;
                drawn = true;
            }
            None if drawn => {
                overlay::publish(&[]);
                drawn = false;
            }
            None => {}
        }
        *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn screen_cmds(
    reels: &[Reel; 3],
    t: Option<f32>,
    bet: u32,
    cash: Option<i64>,
    win: u32,
    shown_win: u32,
    message: &str,
    message_colour: [u8; 4],
    win_line: bool,
    now_s: f32,
    device: Device,
    a: f32,
) -> Vec<Cmd> {
    let pulse = 0.5 + 0.5 * (now_s * 6.0).sin();
    draw_screen(
        &Screen { reels, t, bet, cash, win, shown_win, message, message_colour, win_line, pulse, device },
        a,
        ASPECT.load(Ordering::Relaxed) as f32 / 1000.0,
    )
}

/// The zoom camera's place and aim for a machine: 1.4 m in front of its screen, `h` metres up.
/// The game's arcade cabinets are broken props (an "out of order" paper on the screen): from here
/// the paper sits behind the slot screen and the cabinet's art frames it.
fn machine_camera(m: &Machine, h: f32) -> ([f32; 3], [f32; 3]) {
    let (f, p) = (m.toward, m.thing.pos);
    ([p[0] + f[0] * 1.4, p[1] + f[1] * 1.4, p[2] + h + 0.04], [p[0], p[1], p[2] + h])
}

/// Spawns a machine 1.8 m in front of the player, facing them.
fn place(model: &str) -> Result<Machine, String> {
    let key = world::model_key(model);
    if world::valid_models(vec![model.to_string()])?.is_empty() {
        return Err("the game has no such model".into());
    }
    let (p, h) = world::player()?;
    let f = world::facing(h);
    let at = [p[0] + f[0] * 1.8, p[1] + f[1] * 1.8, p[2] - 0.9];
    let heading = (h + 180.0).rem_euclid(360.0);
    let thing = world::spawn(key, at, heading)?;
    let (dx, dy) = (p[0] - thing.pos[0], p[1] - thing.pos[1]);
    let len = (dx * dx + dy * dy).sqrt();
    let toward = if len > 0.1 { [dx / len, dy / len] } else { world::facing(heading) };
    log(&format!("place: player heading read {h:.1}, machine heading read {:.1}, front toward {:.2} {:.2}", thing.heading, toward[0], toward[1]));
    Ok(Machine { thing, toward })
}

/// Takes `stake` from the game's pocket cash; answers the cash (before, after).
/// Stakes taken so far (all of them), so a payment's check can allow for stakes taken while it waits.
static STAKED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub(super) fn take_stake(stake: u32) -> Result<(i64, i64), String> {
    let (before, after, _) = super::actions::casino_money(1, i64::from(stake), Duration::from_secs(2))?;
    STAKED.fetch_add(before - after, std::sync::atomic::Ordering::AcqRel);
    Ok((before, after))
}

/// Pays `win` through the game's own payment call, then waits (at most 2 s)
/// for the game to book it; answers (cash before, amount filed, cash after).
pub(super) fn pay(win: u32) -> Result<(i64, i64, i64), String> {
    let staked = STAKED.load(std::sync::atomic::Ordering::Acquire);
    let (before, filed, _) = super::actions::casino_money(2, i64::from(win), Duration::from_secs(2))?;
    let until = Instant::now() + Duration::from_secs(2);
    let mut now = before;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok((c, _, _)) = super::actions::casino_money(0, 0, Duration::from_millis(500)) {
            now = c;
            // Stakes taken meanwhile (another game on the phone) come off the cash too.
            let since = STAKED.load(std::sync::atomic::Ordering::Acquire) - staked;
            if c + since >= before + filed {
                return Ok((before, filed, c));
            }
        }
    }
    Err(format!("filed ${filed}, but the cash stayed at ${now} (from ${before})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paytable_returns_about_91_percent() {
        let total: u32 = WEIGHTS.iter().map(|w| w.1).sum();
        let (mut rtp, mut hit) = (0.0f64, 0.0f64);
        for a in WEIGHTS {
            for b in WEIGHTS {
                for c in WEIGHTS {
                    let p = f64::from(a.1 * b.1 * c.1) / f64::from(total).powi(3);
                    let m = multiplier([a.0, b.0, c.0]);
                    rtp += p * f64::from(m);
                    if m > 0 {
                        hit += p;
                    }
                }
            }
        }
        assert!((rtp - 0.9092).abs() < 0.001, "rtp {rtp}");
        assert!((hit - 0.2712).abs() < 0.001, "hit {hit}");
    }

    #[test]
    fn rng_follows_the_weights() {
        let mut r = Rng(12345);
        let mut sevens = 0;
        for _ in 0..160_000 {
            if r.sym() == Sym::Seven {
                sevens += 1;
            }
        }
        // 1 in 16 = 10,000.
        assert!((9_400..10_600).contains(&sevens), "{sevens}");
    }

    #[test]
    fn settings_parse() {
        let s = parse_settings("input = controller\nkey = f9\nbutton = Y\nstake = 250 # comment\nmodel = Prop_X_01a\nscreen_height = 1.4\n");
        assert_eq!(s.input, Use::Controller);
        assert_eq!(s.key, 0x78);
        assert_eq!(s.button, 0x8000);
        assert_eq!(s.stake, 250);
        assert_eq!(s.model, "prop_x_01a");
        assert!((s.screen_height - 1.4).abs() < 1e-6);
        let q = parse_settings("sound = off\nvolume = 250\n");
        assert!(!q.sound);
        assert_eq!(q.volume, 100);
        let d = parse_settings("button = nonsense\nkey = ??\nmodel = ../bad\nscreen_height = 9\nvolume = x\n");
        assert_eq!(d, Settings::default());
        assert_eq!(parse_settings(SETTINGS_TEMPLATE), Settings::default());
    }

    #[test]
    fn stations_and_reach() {
        let st = parse_stations("# casino\n-107.5 3136.7 3.0\n1,2,3\nbad line\n");
        assert_eq!(st.len(), 2);
        assert_eq!(nearest(&st, [-107.0, 3137.5, 3.5]), Some(0));
        assert_eq!(nearest(&st, [-104.0, 3136.7, 3.0]), None);
        assert_eq!(nearest(&st, [-107.5, 3136.7, 9.0]), None);
    }

    #[test]
    fn reels_land_on_the_result() {
        let mut rng = Rng(7);
        for _ in 0..200 {
            let mut r = Reel::new(&mut rng);
            r.pos = rng.below(1000) as f32 / 10.0;
            let want = rng.sym();
            r.plan(want, 1.4, 26.0);
            assert_eq!(r.sym(r.at(1.4) as i64), want);
            assert!(r.at(0.0) - r.from < 1e-4, "starts where it was");
            // It moves forward most of the way.
            assert!(r.at(0.7) > r.from);
        }
    }

    /// Writes previews of the screen and the prompt (`cargo test -- --ignored casino_preview`).
    #[test]
    #[ignore]
    fn casino_preview() {
        load_sprites();
        let mut rng = Rng(3);
        let mut reels = [Reel::new(&mut rng), Reel::new(&mut rng), Reel::new(&mut rng)];
        for (i, r) in reels.iter_mut().enumerate() {
            r.plan([Sym::Seven, Sym::Seven, Sym::Seven][i], 1.0 + 0.38 * i as f32, 26.0);
        }
        let out = std::env::var("CASINO_PREVIEW_DIR").unwrap_or_else(|_| ".".into());
        let full = || screen_cmds(&reels, None, 100, Some(404), 0, 0, "Good luck!", WHITE, false, 0.3, Device::Pad, 1.0);
        let shots: [(&str, Vec<Cmd>); 8] = [
            ("power_1_line", power_cmds(full(), 0.15, 16.0 / 9.0)),
            ("power_2_open", power_cmds(full(), 0.42, 16.0 / 9.0)),
            ("power_3_dark", power_cmds(full(), 0.65, 16.0 / 9.0)),
            ("power_4_on", power_cmds(full(), 1.0, 16.0 / 9.0)),
            ("screen_win", screen_cmds(&reels, Some(5.0), 100, Some(5404), 5000, 5000, "BIG WIN  $5000", GOLD, true, 0.3, Device::Pad, 1.0)),
            ("screen_spin", screen_cmds(&reels, Some(0.45), 100, Some(404), 0, 0, "", WHITE, false, 0.3, Device::Keyboard, 1.0)),
            ("prompt_pad", draw_prompt(&Settings::default(), Device::Pad, 100, 1.0)),
            ("prompt_kb", draw_prompt(&Settings::default(), Device::Keyboard, 100, 1.0)),
        ];
        let mut painter = crate::overlay::Painter::new(crate::app::system_fonts());
        for (name, cmds) in shots {
            let p = painter.paint(&cmds, 1.0).expect("something drawn");
            let (w, h) = (1920u32, 1080u32);
            // Over a dim grey-blue picture, as the game's would be.
            let mut px = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    px[i..i + 4].copy_from_slice(&[(40 + x / 40) as u8, (50 + y / 30) as u8, 70, 255]);
                }
            }
            let lw = p.layers.width as usize;
            for y in 0..p.layers.height as usize {
                for x in 0..lw {
                    let (dx, dy) = (x as i32 + p.origin.0, y as i32 + p.origin.1);
                    if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 {
                        continue;
                    }
                    let s = (y * 2 * lw + x) * 4;
                    let a = u32::from(p.layers.pixels[s + 3]);
                    let d = ((dy as u32 * w + dx as u32) * 4) as usize;
                    for c in 0..3 {
                        px[d + c] = (u32::from(p.layers.pixels[s + c]) + u32::from(px[d + c]) * (255 - a) / 255).min(255) as u8;
                    }
                }
            }
            let png = crate::png::encode(w, h, 4, (w * 4) as usize, &px);
            std::fs::write(format!("{out}/{name}.png"), png).unwrap();
        }
    }

    #[test]
    fn the_screen_and_prompt_draw_something() {
        load_sprites();
        let mut rng = Rng(3);
        let reels = [Reel::new(&mut rng), Reel::new(&mut rng), Reel::new(&mut rng)];
        let c = screen_cmds(&reels, Some(0.5), 100, Some(1234), 600, 300, "WIN  $600", GOLD, true, 1.0, Device::Pad, 1.0);
        assert!(c.len() > 40);
        let p = draw_prompt(&Settings::default(), Device::Keyboard, 100, 1.0);
        assert!(p.iter().any(|c| matches!(c, Cmd::Image { sprite: SP_KEYCAP, .. })));
    }
}
