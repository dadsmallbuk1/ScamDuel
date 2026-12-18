//! ScamDuel: the casino as an app on the game's own phone.
//!
//! Needs a LarpCity runtime with the ScamDuel phone hook
//! (`larpcity-patch/`, `larp-gpu/src/phone_app.rs`); on any other runtime nothing reads the
//! shared memory and this does nothing but look once a tick.
//!
//! The runtime paints this mod's picture onto the phone's screen (a 512x1024
//! picture the game draws and the phone in the player's hand shows), and
//! tells it which home-screen icon the game's white selection ring is on.
//! Here:
//!
//! * On the home screen a "ScamDuel" icon sits in the first free place
//!   after the last app (it follows the apps as the story adds them). Pressing
//!   right on the app before it, or down from the row above, moves the selection onto it: the game's own ring is
//!   erased and ours drawn around the icon. Left or up goes back.
//! * A (Enter) opens the app: the slot machine, full screen on the phone,
//!   the same game as the cabinet (same reels, pay table, real cash).
//!   A / Enter spins, LB RB / left right (arrow keys) change the bet,
//!   B / Backspace goes back to the home screen.
//! * While the app has the selection or is open, the buttons it uses are
//!   held back from the game (the runtime's `hold_buttons`), so the game's
//!   phone does not move under it.
//!
//! The phone's picture is shown about 12% wider than it is tall per pixel
//! (512x1024 on a 9:16 screen): pictures are drawn that much narrower so
//! they look round.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::casino::{self as slots, BETS, GOLD, GREY, LAND_AT, Reel, Rng, Sym, WHITE};
use super::casino_sound::{self as sound, Snd};
use super::scamduel::{self as duel, Keys, Plinko, Rocket};
use super::scamduel_mines::Mines;
use super::scamduel_roulette::Roulette;
use crate::overlay::{Cmd, Painter};

pub(super) const W: usize = 512;
pub(super) const H: usize = 1024;
const PICTURE: usize = W * H * 4;
const HEADER_BYTES: usize = 4096;
const MAPPING_BYTES: usize = HEADER_BYTES + 2 * PICTURE;
const MAGIC: u32 = u32::from_le_bytes(*b"PAPH");
const VERSION: u32 = 1;
const STEP: Duration = Duration::from_millis(33);
/// A picture pixel's width against its height, as the phone shows it.
pub(super) const KX: f32 = 1.0 / 1.12;

/// The shared header (the runtime's `phone_app::Header`, the same layout).
#[allow(dead_code)]
#[repr(C)]
struct Header {
    magic: AtomicU32,
    version: AtomicU32,
    mode: AtomicU32,
    picture_gen: AtomicU32,
    hide_cell: AtomicU32,
    dump_ask: AtomicU32,
    hold_buttons: AtomicU32,
    heartbeat: AtomicU32,
    press_buttons: AtomicU32,
    _mod_reserved: [AtomicU32; 7],
    seen: AtomicU32,
    injected: AtomicU32,
    ring_cell: AtomicU32,
    ring_score: AtomicU32,
    dump_done: AtomicU32,
    format: AtomicU32,
    errors: AtomicU32,
    icons: AtomicU32,
    _runtime_reserved: [AtomicU32; 8],
}

const MODE_ICON: u32 = 2;
const MODE_APP: u32 = 3;
const RING_NONE: u32 = 255;

// The home screen's grid (4 columns, 4 rows; cells numbered row * 4 + column).
const COL_X: [f32; 4] = [99.5, 203.7, 307.9, 412.1];
const ROW_Y: [f32; 4] = [373.0, 490.5, 608.0, 725.5];

/// The app's name, in the phone's name pill.
const APP_NAME: &str = "ScamDuel";

/// Our cell: the first free one after the last app (the phone gets more apps as the story goes on).
fn our_cell(icons: u32) -> Option<u32> {
    if icons == 0 {
        return None;
    }
    let next = 32 - icons.leading_zeros();
    (next < 16).then_some(next)
}

/// Whether a move from the game's ring at `ring` lands on our cell `ours`: right from the cell before it,
/// down from the row above where the game has nothing below.
fn moves_onto(ring: u32, ours: u32, right: bool, down: bool) -> bool {
    (right && ring + 1 == ours) || (down && ring / 4 + 1 == ours / 4 && ring % 4 >= ours % 4)
}

fn centre(cell: u32) -> (f32, f32) {
    (COL_X[(cell % 4) as usize], ROW_Y[(cell / 4) as usize])
}

// XInput buttons (what this reads) and the runtime's pad bits (what it holds).
const X_UP: u16 = 0x0001;
const X_DOWN: u16 = 0x0002;
const X_LEFT: u16 = 0x0004;
const X_RIGHT: u16 = 0x0008;
const X_LB: u16 = 0x0100;
const X_RB: u16 = 0x0200;
const X_A: u16 = 0x1000;
const X_B: u16 = 0x2000;
const X_X: u16 = 0x4000;
const X_Y: u16 = 0x8000;
const H_A: u32 = 0x4;
const H_B: u32 = 0x8;
const H_X: u32 = 0x10;
const H_Y: u32 = 0x20;
const H_UP: u32 = 0x40;
const H_DOWN: u32 = 0x80;
const H_LEFT: u32 = 0x100;
const H_RIGHT: u32 = 0x200;
const H_LB: u32 = 0x400;
const H_RB: u32 = 0x800;
const HOLD_APP: u32 = H_A | H_B | H_X | H_Y | H_UP | H_DOWN | H_LEFT | H_RIGHT | H_LB | H_RB;
const HOLD_FOCUS: u32 = H_A | H_UP | H_DOWN | H_LEFT | H_RIGHT;
const VK_BACK: u8 = 0x08;
const VK_RETURN: u8 = 0x0D;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;
const VK_SPACE: u8 = 0x20;
const VK_DELETE: u8 = 0x2E;

struct Link {
    header: &'static Header,
    base: usize,
}

impl Link {
    /// Makes the shared memory the runtime looks for.
    fn open() -> Option<Link> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, PAGE_READWRITE};
        let name: Vec<u16> = "Local\\PA_PHONE_APP_1".encode_utf16().chain(Some(0)).collect();
        // SAFETY: plain calls; the handle and the view stay for the process' life.
        unsafe {
            let h = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, MAPPING_BYTES as u32, name.as_ptr());
            if h.is_null() {
                return None;
            }
            let view = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, MAPPING_BYTES);
            if view.Value.is_null() {
                return None;
            }
            let header = &*(view.Value as *const Header);
            header.ring_cell.store(RING_NONE, Ordering::Relaxed);
            header.hide_cell.store(RING_NONE, Ordering::Relaxed);
            header.mode.store(MODE_ICON, Ordering::Relaxed);
            header.version.store(VERSION, Ordering::Relaxed);
            header.magic.store(MAGIC, Ordering::Release);
            Some(Link { header, base: view.Value as usize })
        }
    }

    /// A new picture for the runtime (the generation is odd while it is written).
    fn write_picture(&self, px: &[u8]) {
        self.header.picture_gen.fetch_add(1, Ordering::AcqRel);
        // SAFETY: the mapping's picture area is PICTURE bytes; `px` is as long.
        unsafe { std::ptr::copy_nonoverlapping(px.as_ptr(), (self.base + HEADER_BYTES) as *mut u8, PICTURE.min(px.len())) };
        self.header.picture_gen.fetch_add(1, Ordering::AcqRel);
    }

    fn dump(&self) -> Vec<u8> {
        // SAFETY: the mapping's dump area is PICTURE bytes.
        unsafe { std::slice::from_raw_parts((self.base + HEADER_BYTES + PICTURE) as *const u8, PICTURE).to_vec() }
    }
}

static LINK: std::sync::OnceLock<Option<Link>> = std::sync::OnceLock::new();

fn link() -> Option<&'static Link> {
    LINK.get_or_init(Link::open).as_ref()
}

// SAFETY: the header is atomics and the picture is written by this thread only.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

// ---------------------------------------------------------------- painting

/// Paints draw lists into a whole phone picture.
struct Canvas {
    painter: Painter,
    px: Vec<u8>,
}

impl Canvas {
    fn new() -> Canvas {
        Canvas { painter: Painter::new(crate::app::system_fonts()), px: vec![0; PICTURE] }
    }

    /// `cmds` as a 512x1024 picture; straight alpha when `straight` (the runtime blends it), else as painted.
    fn paint(&mut self, cmds: &[Cmd], straight: bool) -> &[u8] {
        self.px.fill(0);
        if let Some(p) = self.painter.paint(cmds, 1.0) {
            let (ox, oy) = (p.origin.0.max(0) as usize, p.origin.1.max(0) as usize);
            let (lw, lh) = (p.layers.width as usize, p.layers.height as usize);
            for y in 0..lh {
                let ty = oy + y;
                if ty >= H || ox >= W {
                    continue;
                }
                let n = lw.min(W - ox);
                let src = &p.layers.pixels[y * 2 * lw * 4..][..n * 4];
                self.px[(ty * W + ox) * 4..][..n * 4].copy_from_slice(src);
            }
        }
        if straight {
            for p in self.px.chunks_exact_mut(4) {
                let a = u32::from(p[3]);
                if a > 0 && a < 255 {
                    for c in &mut p[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
        }
        &self.px
    }
}

pub(super) struct Draw {
    pub(super) cmds: Vec<Cmd>,
    pub(super) a: f32,
}

/// A text size as the painter gets it: an animated (fractional) size is snapped to 4-pixel
/// steps, so the painter meets a few sizes again and again rather than a new one every frame.
fn text_size(size: f32) -> f32 {
    if (size - size.round()).abs() < 0.01 { size.round() } else { (size / 4.0).round().max(1.0) * 4.0 }
}

impl Draw {
    pub(super) fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Rect { x, y, w, h, colour: slots::fade(c, self.a) });
    }
    pub(super) fn text(&mut self, x: f32, y: f32, s: impl Into<String>, size: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Text { x, y, text: s.into(), size: text_size(size), colour: slots::fade(c, self.a) });
    }
    pub(super) fn bold(&mut self, x: f32, y: f32, s: impl Into<String>, size: f32, c: [u8; 4]) {
        self.cmds.push(Cmd::Bold { x, y, text: s.into(), size: text_size(size), colour: slots::fade(c, self.a) });
    }
    pub(super) fn image(&mut self, x: f32, y: f32, w: f32, h: f32, sprite: u16, alpha: f32, clip: [f32; 4]) {
        let a = (alpha * self.a * 255.0).clamp(0.0, 255.0) as u8;
        // Sizes to whole 2-pixel steps, about the same centre: the painter keeps each size it
        // has resized a picture to, and the effects' coins and glows change size every frame.
        let (sw, sh) = ((w / 2.0).round().max(1.0) * 2.0, (h / 2.0).round().max(1.0) * 2.0);
        let (x, y, w, h) = (x + (w - sw) / 2.0, y + (h - sh) / 2.0, sw, sh);
        self.cmds.push(Cmd::Image { x, y, w, h, sprite, alpha: a, clip });
    }
    /// Text centred on `cx`.
    pub(super) fn centred(&mut self, cx: f32, y: f32, s: &str, size: f32, c: [u8; 4]) {
        // Smaller when it would not fit across the screen (a long line of patter).
        let w0 = slots::est(s, size, true);
        // (Shrunk to a whole size, so it still fits; otherwise the size the painter will get.)
        let size = if w0 > W as f32 - 40.0 { (size * (W as f32 - 40.0) / w0).floor() } else { text_size(size) };
        let w = slots::est(s, size, true);
        self.bold(cx - w / 2.0, y, s, size, c);
    }
}

/// The home screen layer: our icon in `cell`; while it has the selection, the ring around it
/// and its name in the pill under the grid (over the game's).
fn home_cmds(cell: u32, focused: bool) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::new(), a: 1.0 };
    let (x, y) = centre(cell);
    d.image(x - 38.0, y - 42.0, 76.0, 84.0, slots::SP_APP_ICON, 1.0, [0.0; 4]);
    if focused {
        // The game's ring: an ellipse of radii 43.5 x 48.8, about 3 pixels wide.
        d.image(x - 45.1, y - 50.6, 90.2, 101.2, slots::SP_RING, 1.0, [0.0; 4]);
        // The pill: the game's is about 138 x 64 at (187, 853) for "WhatUp"; ours covers longer names too.
        let size = 27.0;
        let tw = slots::est(APP_NAME, size, false) * KX;
        let (pw, ph) = ((tw + 56.0).max(176.0), 66.0);
        d.image(256.0 - pw / 2.0, 852.0, pw, ph, slots::SP_PILL, 1.0, [0.0; 4]);
        d.text(256.0 - tw / 2.0, 852.0 + (ph - size * 1.25) / 2.0, APP_NAME, size, [235, 235, 240, 255]);
    }
    d.cmds
}

/// What the app screen shows.
struct View<'a> {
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
    pad: bool,
    /// The app opening: 0..1.
    open: f32,
    /// The last reel teasing a win (the first two match and it hasn't landed): its glow, 0..1.
    tease: f32,
}

const WX: f32 = 36.0;
const WW: f32 = 440.0;
const WY: f32 = 214.0;
const WH: f32 = 330.0;
const CELL_H: f32 = 150.0;
const SYM_H: f32 = 128.0;

fn app_cmds(v: &View) -> Vec<Cmd> {
    let mut d = Draw { cmds: Vec::with_capacity(200), a: 1.0 };
    d.rect(0.0, 0.0, W as f32, H as f32, [8, 4, 16, 255]);
    d.a = v.open;
    d.rect(0.0, 0.0, W as f32, H as f32, [16, 10, 30, 255]);
    d.rect(0.0, 0.0, W as f32, 196.0, [30, 14, 52, 255]);
    d.rect(0.0, 196.0, W as f32, 3.0, [255, 110, 215, 255]);
    // The ScamDuel word mark (900 x 170), then the game's sign (760 x 170), each at its own shape on the phone.
    let lw = 250.0;
    d.image((W as f32 - lw) / 2.0, 16.0, lw, lw * 170.0 / 900.0 / KX, slots::SP_LOGO, 1.0, [0.0; 4]);
    let hw = 330.0;
    d.image((W as f32 - hw) / 2.0, 86.0, hw, hw * 170.0 / 760.0 / KX, slots::SP_HEADER, 1.0, [0.0; 4]);
    // Reel window.
    d.rect(WX - 10.0, WY - 10.0, WW + 20.0, WH + 20.0, [200, 150, 40, 255]);
    d.rect(WX - 5.0, WY - 5.0, WW + 10.0, WH + 10.0, [60, 40, 10, 255]);
    let gap = 10.0;
    let rw = (WW - 2.0 * gap) / 3.0;
    let mid = WY + WH / 2.0;
    let sym_w = SYM_H * KX;
    for (i, reel) in v.reels.iter().enumerate() {
        let rx = WX + i as f32 * (rw + gap);
        // The teasing reel glows gold round its edge.
        if i == 2 && v.tease > 0.0 {
            for k in 0..5 {
                let o = 3.0 + k as f32 * 3.0;
                d.rect(rx - o, WY - o, rw + 2.0 * o, WH + 2.0 * o, slots::fade(GOLD, v.tease * 0.35 * (1.0 - k as f32 / 5.0)));
            }
        }
        d.rect(rx, WY, rw, WH, [250, 246, 236, 255]);
        let clip = [rx, WY, rx + rw, WY + WH];
        let pos = v.t.map_or(reel.pos, |t| reel.at(t));
        let speed = match v.t {
            Some(t) if t < reel.stop_at => ((reel.at(t + 0.02) - reel.at(t)) / 0.02).abs(),
            _ => 0.0,
        };
        let base = pos.floor() as i64;
        for k in base - 2..=base + 2 {
            let y = mid - (k as f32 - pos) * CELL_H - SYM_H / 2.0;
            let sym = reel.sym(k);
            let blur = (speed / 25.0).clamp(0.0, 1.0);
            let x = rx + (rw - sym_w) / 2.0;
            if blur > 0.15 {
                for g in [-0.22f32, 0.22] {
                    d.image(x, y + g * CELL_H * blur, sym_w, SYM_H, sym.sprite(), 0.25 * blur, clip);
                }
            }
            // The winning symbols glow and bounce.
            let won = v.win_line && k as f32 == pos;
            let y = if won { y - 8.0 * v.pulse } else { y };
            if won {
                let p = 0.55 + 0.45 * v.pulse;
                d.image(x - 30.0 * KX, y - 30.0, sym_w + 60.0 * KX, SYM_H + 60.0, slots::SP_GLOW, p, clip);
            }
            d.image(x, y, sym_w, SYM_H, sym.sprite(), 1.0 - 0.45 * blur, clip);
        }
        d.image(rx, WY, rw, WH, slots::SP_SHADE, 1.0, clip);
    }
    let line_c = if v.win_line { slots::fade(GOLD, 0.6 + 0.4 * v.pulse) } else { [255, 80, 120, 200] };
    d.rect(WX - 6.0, mid - 2.0, WW + 12.0, 4.0, line_c);
    d.rect(WX - 28.0, mid - 11.0, 14.0, 22.0, line_c);
    d.rect(WX + WW + 14.0, mid - 11.0, 14.0, 22.0, line_c);
    // Meters: cash across, then bet and win.
    let meter = |d: &mut Draw, x: f32, y: f32, w: f32, label: &str, value: String, hot: bool| {
        d.rect(x, y, w, 80.0, [0, 0, 0, 170]);
        d.rect(x, y, w, 3.0, if hot { GOLD } else { [255, 70, 190, 200] });
        d.text(x + 16.0, y + 9.0, label, 17.0, GREY);
        d.bold(x + 16.0, y + 32.0, value, 32.0, if hot { GOLD } else { WHITE });
    };
    let my = WY + WH + 30.0;
    meter(&mut d, WX, my, WW, "CASH", v.cash.map_or("...".into(), |c| format!("${c}")), false);
    let hw2 = (WW - 12.0) / 2.0;
    meter(&mut d, WX, my + 92.0, hw2, "BET", format!("${}", v.bet), false);
    duel::max_tag(&mut d, WX, my + 92.0, hw2, v.bet, v.cash, None, false);
    let win = if v.shown_win > 0 { format!("${}", v.shown_win) } else { "-".into() };
    meter(&mut d, WX + hw2 + 12.0, my + 92.0, hw2, "WIN", win, v.win > 0);
    // Message.
    let size = if v.win > 0 { 38.0 } else { 27.0 };
    d.centred(W as f32 / 2.0, my + 188.0, v.message, size, v.message_colour);
    // Pay table, two rows of three.
    let ty = my + 246.0;
    let rows: [[(Sym, u8, &str); 3]; 2] = [
        [(Sym::Seven, 3, "50x"), (Sym::Bar, 3, "25x"), (Sym::Bell, 3, "12x")],
        [(Sym::Lemon, 3, "6x"), (Sym::Cherry, 3, "6x"), (Sym::Cherry, 2, "2x")],
    ];
    let cw = WW / 3.0;
    for (r, row) in rows.iter().enumerate() {
        for (c, (sym, n, m)) in row.iter().enumerate() {
            let cx = WX + c as f32 * cw + 6.0;
            let y = ty + r as f32 * 40.0;
            for j in 0..*n {
                d.image(cx + j as f32 * 22.0, y, 30.0 * KX, 30.0, sym.sprite(), 1.0, [0.0; 4]);
            }
            d.bold(cx + 76.0, y + 3.0, *m, 19.0, GOLD);
        }
    }
    // Controls.
    let by = H as f32 - 92.0;
    d.rect(0.0, by - 14.0, W as f32, 78.0, [0, 0, 0, 150]);
    let icon = 36.0;
    let mut bx = 26.0;
    let item = |d: &mut Draw, bx: &mut f32, icons: &[(u16, f32)], label: &str| {
        for &(sp, w) in icons {
            d.image(*bx, by, icon * w * KX, icon, sp, 1.0, [0.0; 4]);
            *bx += icon * w * KX + 4.0;
        }
        d.text(*bx + 3.0, by + 7.0, label, 20.0, WHITE);
        *bx += slots::est(label, 20.0, false) + 24.0;
    };
    if v.pad {
        item(&mut d, &mut bx, &[(slots::SP_A, 1.0)], "Spin");
        item(&mut d, &mut bx, &[(slots::SP_LB, 1.5), (slots::SP_RB, 1.5)], "Bet");
        item(&mut d, &mut bx, &[(slots::SP_B, 1.0)], "Back");
    } else {
        item(&mut d, &mut bx, &[(slots::SP_KEYCAP, 1.0)], "Spin (Enter)");
        item(&mut d, &mut bx, &[(slots::SP_KEY_LEFT, 1.0), (slots::SP_KEY_RIGHT, 1.0)], "Bet");
        item(&mut d, &mut bx, &[(slots::SP_KEYCAP, 1.0)], "Back");
    }
    d.cmds
}

// ---------------------------------------------------------------- the thread

/// A test's presses (XInput bits), taken by the next tick as if pressed.
static PRESS: AtomicU32 = AtomicU32::new(0);
static STATUS: Mutex<String> = Mutex::new(String::new());

pub(crate) fn start() {
    let _ = std::thread::Builder::new().name("casino-phone".into()).spawn(run);
}

struct Spin {
    started: Instant,
    result: [Sym; 3],
    win: u32,
    bet: u32,
    ticket: duel::Ticket,
    /// The first two reels match: the last one slows down with a drum roll.
    tease: bool,
}

/// Which ScamDuel screen the app shows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Lobby,
    Slots,
    Plinko,
    Rocket,
    Mines,
    Roulette,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Home,
    App(Instant),
}

fn run() {
    slots::load_sprites();
    let Some(link) = link() else {
        slots::log("phone: no shared memory");
        return;
    };
    let h = link.header;
    let mut canvas: Option<Canvas> = None;
    let mut pads = crate::poll::Pads::default();
    let mut rng = Rng::new();
    let mut reels = [Reel::new(&mut rng), Reel::new(&mut rng), Reel::new(&mut rng)];
    let mut bet_i = 3usize;
    let mut spin: Option<Spin> = None;
    let mut cash: Option<i64> = None;
    let mut cash_seq = 0u64;
    let mut message = String::from("Feeling lucky, big spender?");
    let mut message_colour = WHITE;
    let mut last_win: (u32, Instant) = (0, Instant::now());
    let mut win_line = false;
    let mut reel_ids = [0u32; 3];
    let mut drum: Option<u32> = None;
    let mut landed = [true; 3];
    let mut coins = 10u32;
    let mut at = At::Home;
    let mut screen = Screen::Lobby;
    let mut screen_at = Instant::now();
    let mut shown_cash: Option<f64> = None;
    let mut lobby_sel = 0usize;
    let mut plinko = Plinko::new();
    let mut rocket = Rocket::new();
    let mut mines = Mines::new();
    let mut roulette = Roulette::new();
    let mut focus: Option<u32> = None;
    let mut seen = 0u32;
    let mut seen_at = Instant::now() - Duration::from_secs(5);
    let mut not_home_since: Option<Instant> = None;
    let mut home_drawn: Option<(u32, bool)> = None;
    let mut ours: Option<u32> = None;
    let (mut pad_was, mut keys_was) = (0u16, [false; 256]);
    let mut pad_device = true;
    let mut paint_ms = 0.0f32;
    let mut spins = 0u32;
    let mut beat = 0u32;
    let started = Instant::now();
    let mut announced = false;
    let mut tick_at = Instant::now();
    let mut worst_ms = 0.0f32;
    loop {
        std::thread::sleep(STEP);
        // The longest a tick took lately (a freeze shows here), fading over about ten seconds.
        let gap = tick_at.elapsed().as_secs_f32() * 1000.0;
        tick_at = Instant::now();
        worst_ms = (worst_ms * 0.997).max(gap);
        beat = beat.wrapping_add(1);
        h.heartbeat.store(beat, Ordering::Release);
        let now_seen = h.seen.load(Ordering::Acquire);
        if now_seen != seen {
            seen = now_seen;
            seen_at = Instant::now();
            if !announced {
                announced = true;
                slots::log("phone: the runtime draws the phone's screen with this mod's link");
            }
        }
        // The phone is up while the game keeps drawing its screen.
        let up = seen_at.elapsed() < Duration::from_millis(400);
        let ring = h.ring_cell.load(Ordering::Acquire);
        let home = ring != RING_NONE;
        if home && let Some(c) = our_cell(h.icons.load(Ordering::Acquire)) {
            ours = Some(c);
        }

        // Inputs: edges, with the game's window in front.
        let focused = crate::poll::focused();
        let (mut pad_now, moved) = if focused { pads.state() } else { (0, false) };
        let test = PRESS.swap(0, Ordering::AcqRel) as u16;
        pad_now |= test;
        let mut keys_now = [false; 256];
        for vk in [VK_BACK, VK_RETURN, VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN, VK_SPACE, VK_DELETE] {
            keys_now[vk as usize] = focused && crate::poll::down(vk);
        }
        let pressed = |b: u16, vk: u8| (pad_now & b != 0 && pad_was & b == 0) || (keys_now[vk as usize] && !keys_was[vk as usize]);
        if pad_now != 0 || moved {
            pad_device = true;
        } else if keys_now.iter().any(|&k| k) {
            pad_device = false;
        }
        let (p_up, p_down, p_left, p_right) = (pressed(X_UP, VK_UP), pressed(X_DOWN, VK_DOWN), pressed(X_LEFT, VK_LEFT), pressed(X_RIGHT, VK_RIGHT));
        // A over a BIG or MEGA WIN skips it, and the game doesn't see the press.
        let p_a = pressed(X_A, VK_RETURN) && !(up && matches!(at, At::App(_)) && super::scamduel_fx::skip());
        let p_b = pressed(X_B, VK_BACK);
        let p_lb = pressed(X_LB, 0);
        let p_rb = pressed(X_RB, 0);
        let p_x = pressed(X_X, VK_SPACE);
        let p_y = pressed(X_Y, VK_DELETE);
        pad_was = pad_now & !test;
        keys_was = keys_now;

        // Where the player is in the phone.
        let mut hold = 0u32;
        if !up {
            if matches!(at, At::App(_)) {
                rocket.leave(&mut cash);
                mines.leave(&mut cash);
                roulette.leave();
            }
            if matches!(at, At::App(_)) && spin.is_none() {
                sound::stop_all();
            }
            if spin.is_none() {
                at = At::Home;
            }
            focus = None;
        } else {
            match at {
                At::Home => match (focus, ours) {
                    (None, Some(c)) if home => {
                        // Hold the move onto our cell from the game, and take it.
                        let right = ring + 1 == c;
                        let down = moves_onto(ring, c, false, true);
                        hold = (if right { H_RIGHT } else { 0 }) | (if down { H_DOWN } else { 0 });
                        if moves_onto(ring, c, p_right, p_down) {
                            focus = Some(ring);
                            hold = HOLD_FOCUS;
                            sound::play(Snd::ClickUp, 0.35, 0.0);
                        }
                    }
                    (None, _) => {}
                    (Some(origin), _) => {
                        hold = HOLD_FOCUS;
                        if !home || (ring < 16 && ring != origin) || p_left || p_up {
                            focus = None;
                            if p_left || p_up {
                                sound::play(Snd::ClickDown, 0.35, 0.0);
                            }
                        } else if p_a {
                            at = At::App(Instant::now());
                            screen = Screen::Lobby;
                            hold = HOLD_APP;
                            message = "Feeling lucky, big spender?".into();
                            message_colour = WHITE;
                            sound::play(Snd::PowerOn, 0.6, 0.0);
                            slots::log("phone: app opened");
                        }
                    }
                },
                At::App(_) => {
                    hold = HOLD_APP;
                    // The game left its home screen under the app (a call, say): close the app.
                    if home {
                        not_home_since = None;
                    } else if not_home_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(400) && spin.is_none() {
                        rocket.leave(&mut cash);
                        mines.leave(&mut cash);
                        roulette.leave();
                        at = At::Home;
                        focus = None;
                        not_home_since = None;
                        sound::stop_all();
                        slots::log("phone: the game left its home screen; app closed");
                    }
                    let keys = Keys { up: p_up, down: p_down, left: p_left, right: p_right, a: p_a, b: p_b, lb: p_lb, rb: p_rb, x: p_x, y: p_y };
                    if matches!(at, At::App(_)) && screen == Screen::Lobby {
                        if p_up || p_down {
                            let n = duel::GAMES.len();
                            lobby_sel = if p_down { (lobby_sel + 1) % n } else { (lobby_sel + n - 1) % n };
                            sound::play(Snd::UiMove, 0.5, 0.0);
                        }
                        if p_b {
                            at = At::Home;
                            sound::stop_all();
                            sound::play(Snd::PowerOff, 0.6, 0.0);
                            slots::log("phone: app closed");
                        } else if p_a {
                            screen = [Screen::Slots, Screen::Plinko, Screen::Rocket, Screen::Mines, Screen::Roulette][lobby_sel];
                            screen_at = Instant::now();
                            if screen == Screen::Rocket {
                                rocket.resume_sound();
                            }
                            sound::play(Snd::UiOpen, 0.6, 0.0);
                            slots::log(&format!("scamduel: {:?}", screen));
                        }
                    } else if matches!(at, At::App(_)) && screen == Screen::Plinko {
                        if plinko.input(&keys, &mut rng, &mut cash) {
                            screen = Screen::Lobby;
                            screen_at = Instant::now();
                        }
                    } else if matches!(at, At::App(_)) && screen == Screen::Mines {
                        if mines.input(&keys, &mut rng, &mut cash) {
                            screen = Screen::Lobby;
                            screen_at = Instant::now();
                        }
                    } else if matches!(at, At::App(_)) && screen == Screen::Roulette {
                        if roulette.input(&keys, &mut rng, &mut cash) {
                            screen = Screen::Lobby;
                            screen_at = Instant::now();
                        }
                    } else if matches!(at, At::App(_)) && screen == Screen::Rocket {
                        if rocket.input(&keys, &mut rng, &mut cash) {
                            screen = Screen::Lobby;
                            screen_at = Instant::now();
                        }
                    } else if spin.is_none() && matches!(at, At::App(_)) {
                        if p_rb || p_right {
                            if bet_i + 1 < BETS.len() {
                                bet_i += 1;
                                sound::play(Snd::ClickUp, 0.6, 0.0);
                            } else {
                                sound::play(Snd::Denied, 0.45, 0.0);
                            }
                        }
                        if p_lb || p_left {
                            if bet_i > 0 {
                                bet_i -= 1;
                                sound::play(Snd::ClickDown, 0.6, 0.0);
                            } else {
                                sound::play(Snd::Denied, 0.45, 0.0);
                            }
                        }
                        if p_b {
                            screen = Screen::Lobby;
                            screen_at = Instant::now();
                            sound::play(Snd::UiBack, 0.5, 0.0);
                        } else if p_a {
                            let bet = BETS[bet_i];
                            match duel::open_bet(bet, None, "slots", &mut cash) {
                                Ok(ticket) => {
                                    let result = [rng.sym(), rng.sym(), rng.sym()];
                                    let win = slots::multiplier(result) * bet;
                                    // Two alike on the first reels: the last one takes its time (the suspense is the point).
                                    let tease = result[0] == result[1];
                                    for (i, r) in reels.iter_mut().enumerate() {
                                        let extra = if tease && i == 2 { 1.6 } else { 0.0 };
                                        r.plan(result[i], 1.0 + 0.38 * i as f32 + extra, 26.0);
                                    }
                                    spins += 1;
                                    spin = Some(Spin { started: Instant::now(), result, win, bet, ticket, tease });
                                    sound::play(Snd::SpinStart, 0.8, 0.0);
                                    for (i, pan) in [-0.4f32, 0.0, 0.4].into_iter().enumerate() {
                                        reel_ids[i] = sound::play_loop(Snd::ReelLoop, 0.45, pan);
                                    }
                                    landed = [false; 3];
                                    message.clear();
                                    win_line = false;
                                    last_win = (0, Instant::now());
                                }
                                Err(e) => {
                                    slots::log(&format!("phone: no spin: {e}"));
                                    message = e;
                                    message_colour = [255, 120, 120, 255];
                                }
                            }
                        }
                    }
                }
            }
        }

        // ScamDuel's games run on, on screen or not (balls land and pay; a rocket blows up).
        let app_up = up && matches!(at, At::App(_));
        plinko.tick(app_up && screen == Screen::Plinko, &mut cash);
        rocket.tick(app_up && screen == Screen::Rocket, &mut cash);
        duel::day_tick();
        roulette.tick(app_up && screen == Screen::Roulette, &mut cash);

        // Reels landing and the spin's end (on or off the screen: a spin always pays).
        if let Some(s) = &spin {
            let t = s.started.elapsed().as_secs_f32();
            for i in 0..3 {
                if !landed[i] && t >= reels[i].stop_at * LAND_AT {
                    landed[i] = true;
                    sound::stop(reel_ids[i]);
                    sound::play(Snd::ReelStop, 0.85, [-0.4, 0.0, 0.4][i]);
                    if i == 1 && s.tease && up && matches!(at, At::App(_)) {
                        drum = Some(sound::play_loop(Snd::DrumRoll, 0.5, 0.35));
                    }
                    if i == 2
                        && let Some(id) = drum.take()
                    {
                        sound::stop(id);
                    }
                }
            }
        }
        if let Some(s) = &spin
            && s.started.elapsed().as_secs_f32() >= reels[2].stop_at + 0.15
        {
            for r in reels.iter_mut() {
                r.pos = r.to;
            }
            let names = s.result.map(|r| r.name()).join(" ");
            let won = if duel::stake_failed(s.ticket.id) { 0 } else { duel::settle(s.ticket, s.win, format!("slots win on {names}"), &mut cash) };
            if duel::stake_failed(s.ticket.id) {
                duel::settle(s.ticket, 0, String::new(), &mut cash);
                message = "Bet bounced. Like your checks.".into();
                message_colour = [255, 120, 120, 255];
            } else if s.win > 0 {
                let s = &Spin { win: won, ..*s };
                message = if s.win >= s.bet * 10 {
                    duel::quip(&["JACKPOT, BABY  {}", "Oh yes, OH YES  {}", "Somebody's getting lucky  {}"], &format!("${}", s.win))
                } else {
                    duel::quip(&["Nice pull  {}", "It came through  {}", "Satisfying  {}"], &format!("${}", s.win))
                };
                message_colour = GOLD;
                win_line = true;
                last_win = (s.win, Instant::now());
                // Wins of 2x and up get ScamDuel's own show (`scamduel_fx`); a smaller one keeps the machine's chime.
                if s.win < s.bet * 2 {
                    sound::play(Snd::WinSmall, 0.8, 0.0);
                    coins = 0;
                } else {
                    coins = 10;
                }
            } else {
                slots::log(&format!("phone lose on {names}"));
                message = duel::quip(&["Nothing. Pull harder.", "Dry spin. Happens to everyone.", "Nope. Again, sweetheart?", "Not even a tingle."], "");
                message_colour = GREY;
            }
            spin = None;
        }
        if last_win.0 > 0 && coins < 10 && last_win.1.elapsed().as_secs_f32() >= coins as f32 * 0.1 {
            coins += 1;
            sound::play(Snd::Coin, 0.3, ((coins % 3) as f32 - 1.0) * 0.3);
        }

        // Cash, about once a second while the app is open.
        // (Read on a thread of its own: the game takes a while to answer.)
        duel::watch_cash(matches!(at, At::App(_)) && up && spin.is_none());
        if let Some(c) = duel::cash_read(&mut cash_seq) {
            cash = Some(c);
        }

        // Tell the runtime, and paint.
        h.hold_buttons.store(if up { hold } else { 0 }, Ordering::Release);
        h.hide_cell.store(if matches!(at, At::Home) { focus.unwrap_or(RING_NONE) } else { RING_NONE }, Ordering::Release);
        let canvas = canvas.get_or_insert_with(Canvas::new);
        match at {
            At::App(opened) if up => {
                let t0 = Instant::now();
                let open = (opened.elapsed().as_secs_f32() / 0.25).clamp(0.0, 1.0);
                let shown = if last_win.0 > 0 { (last_win.0 as f32 * last_win.1.elapsed().as_secs_f32().min(1.0)) as u32 } else { 0 };
                let view = View {
                    cash: shown_cash.map(|c| c.round() as i64),
                    reels: &reels,
                    t: spin.as_ref().map(|s| s.started.elapsed().as_secs_f32()),
                    bet: BETS[bet_i],
                    win: last_win.0,
                    shown_win: shown,
                    message: if spin.is_some() { "" } else { &message },
                    message_colour,
                    win_line,
                    pulse: 0.5 + 0.5 * (started.elapsed().as_secs_f32() * 6.0).sin(),
                    pad: pad_device,
                    open: 1.0 - (1.0 - open).powi(3),
                    tease: match &spin {
                        Some(s) if s.tease && landed[1] && !landed[2] => 0.6 + 0.4 * (started.elapsed().as_secs_f32() * 12.0).sin(),
                        _ => 0.0,
                    },
                };
                // The balance counts toward the cash; a new screen fades in.
                shown_cash = match (shown_cash, cash) {
                    (Some(s), Some(c)) if (c as f64 - s).abs() > 1.0 => Some(s + (c as f64 - s) * 0.2),
                    (_, c) => c.map(|c| c as f64),
                };
                let open = (1.0 - (1.0 - open).powi(3)).min(0.35 + 0.65 * (screen_at.elapsed().as_secs_f32() / 0.18).min(1.0));
                let cash = shown_cash.map(|c| c.round() as i64);
                let pulse = 0.5 + 0.5 * (started.elapsed().as_secs_f32() * 6.0).sin();
                let cmds = match screen {
                    Screen::Slots => app_cmds(&view),
                    Screen::Lobby => duel::lobby_cmds(lobby_sel, cash, pad_device, open, pulse),
                    Screen::Mines => mines.cmds(cash, pad_device, open),
                    Screen::Roulette => roulette.cmds(cash, pad_device, open, pulse),
                    Screen::Plinko => plinko.cmds(cash, pad_device, open),
                    Screen::Rocket => rocket.cmds(cash, pad_device, open, (pulse * 3.0).fract()),
                };
                // The win and loss effects over the game (`scamduel_fx`).
                let mut d = Draw { cmds, a: 1.0 };
                super::scamduel_fx::draw(&mut d);
                let cmds = d.cmds;
                let px = canvas.paint(&cmds, false);
                link.write_picture(px);
                h.mode.store(MODE_APP, Ordering::Release);
                home_drawn = None;
                paint_ms = paint_ms * 0.9 + t0.elapsed().as_secs_f32() * 100.0;
            }
            _ => {
                let f = focus.is_some();
                if let Some(c) = ours
                    && home_drawn != Some((c, f))
                {
                    let px = canvas.paint(&home_cmds(c, f), true);
                    link.write_picture(px);
                    home_drawn = Some((c, f));
                }
                h.mode.store(MODE_ICON, Ordering::Release);
            }
        }
        *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = format!(
            "up {up} ring {ring} icons {:#06x} ours {ours:?} at {} screen {screen:?} drops {} rounds {} mines {} roulette {} paying {} sound {}/{}/{} worst_tick_ms {worst_ms:.0} focus {focus:?} hold {hold:#x} mode {} seen {} injected {} errors {} format {} bet {} cash {cash:?} spins {spins} spinning {} paint_ms {paint_ms:.1}",
            h.icons.load(Ordering::Relaxed),
            if matches!(at, At::Home) { "home" } else { "app" },
            plinko.drops,
            rocket.rounds,
            mines.rounds,
            roulette.spins,
            duel::paying(),
            sound::STARTED.load(Ordering::Relaxed),
            sound::PLAYED.load(Ordering::Relaxed),
            sound::ERROR.load(Ordering::Relaxed),
            h.mode.load(Ordering::Relaxed),
            h.seen.load(Ordering::Relaxed),
            h.injected.load(Ordering::Relaxed),
            h.errors.load(Ordering::Relaxed),
            h.format.load(Ordering::Relaxed),
            BETS[bet_i],
            spin.is_some(),
        );
    }
}

/// Test commands: `phone status`, `phone press up|down|left|right|a|b|lb|rb`, `phone dump <png path>`.
pub(crate) fn command(words: &[&str]) -> Result<String, String> {
    match words.first().copied() {
        Some("status") | None => Ok(STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()),
        Some("press") => {
            let b = match words.get(1).copied() {
                Some("up") => X_UP,
                Some("down") => X_DOWN,
                Some("left") => X_LEFT,
                Some("right") => X_RIGHT,
                Some("a") => X_A,
                Some("b") => X_B,
                Some("lb") => X_LB,
                Some("rb") => X_RB,
                Some("x") => X_X,
                Some("y") => X_Y,
                _ => return Err("press up|down|left|right|a|b|x|y|lb|rb".into()),
            };
            PRESS.fetch_or(u32::from(b), Ordering::AcqRel);
            Ok("pressed".into())
        }
        Some("game") => {
            // A press for the game itself (through the runtime's pads), for tests without the window in front.
            let b = match words.get(1).copied() {
                Some("up") => H_UP,
                Some("down") => H_DOWN,
                Some("left") => H_LEFT,
                Some("right") => H_RIGHT,
                Some("a") => H_A,
                Some("b") => H_B,
                Some("x") => H_X,
                Some("y") => H_Y,
                _ => return Err("game up|down|left|right|a|b|x|y [ms]".into()),
            };
            let ms = words.get(2).and_then(|w| w.parse().ok()).unwrap_or(150u64).min(5000);
            let link = link().ok_or("no link")?;
            link.header.press_buttons.fetch_or(b, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(ms));
            link.header.press_buttons.fetch_and(!b, Ordering::AcqRel);
            Ok(format!("pressed for the game {ms} ms"))
        }
        Some("dump") => {
            if words.len() < 2 {
                return Err("dump <png path>".into());
            }
            let path = &words[1..].join(" ");
            let link = link().ok_or("no link")?;
            let ask = link.header.dump_ask.fetch_add(1, Ordering::AcqRel) + 1;
            let until = Instant::now() + Duration::from_secs(3);
            while link.header.dump_done.load(Ordering::Acquire) != ask {
                if Instant::now() > until {
                    return Err("the runtime did not copy the phone's screen (is the phone up?)".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let px = link.dump();
            let png = crate::png::encode(W as u32, H as u32, 4, W * 4, &px);
            std::fs::write(path, png).map_err(|e| e.to_string())?;
            Ok(format!("wrote {path}"))
        }
        Some("crash") => {
            // The next Rocket round blows up at this multiplier (tests).
            let m: f64 = words.get(1).and_then(|w| w.parse().ok()).ok_or("crash <multiplier>")?;
            duel::FORCE_CRASH.store((m * 100.0).round().max(100.0) as u32, Ordering::Release);
            Ok(format!("next rocket round crashes at {m:.2}x"))
        }
        Some("profit") => {
            // Today's ScamDuel profit set (tests of the daily limit).
            let p: i64 = words.get(1).and_then(|w| w.parse().ok()).ok_or("profit <dollars>")?;
            duel::set_profit(p);
            Ok(format!("today's profit set to {p}: {} left", duel::day_left()))
        }
        Some("limits") => Ok(format!("day left {}, max win on 1000 with 15000 cash {:?}", duel::day_left(), duel::max_win_for(1000, Some(15_000)))),
        Some(w) => Err(format!("unknown phone command {w}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_cell_follows_the_apps() {
        assert_eq!(our_cell(0), None);
        assert_eq!(our_cell(0x03FF), Some(10)); // 10 apps (the test save): row 3, column 3
        assert_eq!(our_cell(0x3FFF), Some(14)); // 14 apps (Pocket-iOS's phone)
        assert_eq!(our_cell(0xFFFF), None);
        // 10 apps, ours at 10: right from 9; down from 6 and 7 (nothing under 7), not from 4 or 5.
        assert!(moves_onto(9, 10, true, false));
        assert!(moves_onto(6, 10, false, true) && moves_onto(7, 10, false, true));
        assert!(!moves_onto(5, 10, false, true) && !moves_onto(4, 10, false, true));
        assert!(!moves_onto(9, 10, false, true) && !moves_onto(8, 10, true, false));
    }

    #[test]
    fn the_header_is_the_runtimes() {
        assert_eq!(std::mem::size_of::<Header>(), 4 * 32);
        assert!(std::mem::size_of::<Header>() <= HEADER_BYTES);
    }

    /// How long the phone takes to paint a climbing Rocket round under a MEGA WIN, a frame at a time.
    #[test]
    #[ignore]
    fn paint_timing() {
        slots::load_sprites();
        let mut canvas = Canvas::new();
        let mut r = Rocket::new();
        super::super::scamduel_fx::stage(100, 17_000, 0.0);
        let mut worst = 0.0f32;
        let mut late = Vec::new();
        let n = 120;
        for f in 0..n {
            r.preview(2.0 + f as f32 * 0.15, 50.0, false);
            let mut d = Draw { cmds: r.cmds(Some(12_345), true, 1.0, (f as f32 * 0.37).fract()), a: 1.0 };
            super::super::scamduel_fx::draw(&mut d);
            let t = Instant::now();
            canvas.paint(&d.cmds, false);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            worst = worst.max(ms);
            if f >= 10 {
                late.push(ms);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        late.sort_by(f32::total_cmp);
        println!(
            "paint after the first 10 frames: {:.1} ms on average, {:.1} ms at the 95th percentile, worst {worst:.1} ms overall",
            late.iter().sum::<f32>() / late.len() as f32,
            late[late.len() * 95 / 100]
        );
    }

    /// The phone pictures as PNGs, to look at (CASINO_PREVIEW_DIR).
    #[test]
    #[ignore]
    fn phone_preview() {
        let Ok(dir) = std::env::var("CASINO_PREVIEW_DIR") else { return };
        slots::load_sprites();
        let mut canvas = Canvas::new();
        let mut rng = Rng::new();
        let mut reels = [Reel::new(&mut rng), Reel::new(&mut rng), Reel::new(&mut rng)];
        for (i, r) in reels.iter_mut().enumerate() {
            r.plan(Sym::Seven, 1.0 + 0.38 * i as f32, 26.0);
        }
        for (name, t, win) in [("phone_app_spin", Some(0.5f32), 0u32), ("phone_app_win", None, 5000)] {
            if t.is_none() {
                for r in reels.iter_mut() {
                    r.pos = r.to;
                }
            }
            let v = View {
                reels: &reels,
                t,
                bet: 100,
                cash: Some(12_345),
                win,
                shown_win: win,
                message: if win > 0 { "Somebody's getting lucky  $5000" } else { "" },
                message_colour: GOLD,
                win_line: win > 0,
                pulse: 1.0,
                pad: true,
                open: 1.0,
                tease: 0.0,
            };
            let px = canvas.paint(&app_cmds(&v), false).to_vec();
            std::fs::write(format!("{dir}/{name}.png"), crate::png::encode(W as u32, H as u32, 4, W * 4, &px)).unwrap();
        }
        let save = |canvas: &mut Canvas, name: &str, cmds: Vec<Cmd>| {
            let px = canvas.paint(&cmds, false).to_vec();
            std::fs::write(format!("{dir}/{name}.png"), crate::png::encode(W as u32, H as u32, 4, W * 4, &px)).unwrap();
        };
        duel::preview_today();
        save(&mut canvas, "scamduel_lobby", duel::lobby_cmds(1, Some(12_345), true, 1.0, 1.0));
        // The win and loss effects over Plinko (`scamduel_fx`): each tier part-way in.
        for (name, bet, paid, t) in [
            ("fx_loss", 100, 60, 0.12),
            ("fx_small", 100, 150, 0.3),
            ("fx_nice", 100, 400, 0.35),
            ("fx_big", 100, 2_400, 0.9),
            ("fx_mega", 100, 17_000, 1.6),
        ] {
            let mut p = Plinko::new();
            p.preview();
            super::super::scamduel_fx::stage(bet, paid, t);
            let mut d = Draw { cmds: p.cmds(Some(12_345), true, 1.0), a: 1.0 };
            super::super::scamduel_fx::draw(&mut d);
            save(&mut canvas, name, d.cmds);
        }
        let mut m = Mines::new();
        m.preview(5, false);
        save(&mut canvas, "scamduel_mines", m.cmds(Some(12_345), true, 1.0));
        let mut m = Mines::new();
        m.preview(4, true);
        save(&mut canvas, "scamduel_mines_lost", m.cmds(Some(12_345), true, 1.0));
        let mut r = Roulette::new();
        r.preview(true);
        save(&mut canvas, "scamduel_roulette_spin", r.cmds(Some(12_345), true, 1.0, 1.0));
        let mut r = Roulette::new();
        r.preview(false);
        save(&mut canvas, "scamduel_roulette_win", r.cmds(Some(12_345), true, 1.0, 1.0));
        let mut p = Plinko::new();
        p.preview();
        save(&mut canvas, "scamduel_plinko", p.cmds(Some(12_345), true, 1.0));
        let mut r = Rocket::new();
        r.preview(9.0, 5.0, false);
        save(&mut canvas, "scamduel_rocket_flying", r.cmds(Some(12_345), true, 1.0, 0.8));
        r.preview(0.0, 3.42, true);
        save(&mut canvas, "scamduel_rocket_crashed", r.cmds(Some(12_345), true, 1.0, 0.8));
        r.preview(21.0, 50.0, false);
        save(&mut canvas, "scamduel_rocket_high", r.cmds(Some(12_345), true, 1.0, 0.8));
        r.preview_cashed(9.0, 2.25);
        save(&mut canvas, "scamduel_rocket_cashed", r.cmds(Some(12_345), true, 1.0, 0.8));
        for (name, f) in [("phone_home_icon", false), ("phone_home_focus", true)] {
            let px = canvas.paint(&home_cmds(10, f), true).to_vec();
            std::fs::write(format!("{dir}/{name}.png"), crate::png::encode(W as u32, H as u32, 4, W * 4, &px)).unwrap();
            std::fs::write(format!("{dir}/{name}.raw"), &px).unwrap();
        }
    }
}
