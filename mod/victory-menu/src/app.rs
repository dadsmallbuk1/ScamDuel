//! The running menu: a thread of its own reads the keys and the pads,
//! moves the menu and paints it when it changes; a present asks what there
//! is to do ([`knobs::work`], one atomic load, all a present pays while the
//! menu is closed) and takes the newest picture when it is open
//! ([`frame`]). Closed, the thread looks at F5 and the pads sixty times a
//! second. `VICTORY_MENU_OPEN=1` starts it open, for a test with no
//! keyboard.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use crate::actions::Player;
use crate::font::FontSource;
use crate::input::{Held, Keys};
use crate::knobs;
use crate::model::{Input, Menu, View};
use crate::paint::{Fonts, Layers, paint};
use crate::tree::{VIctory, MODS, pages_with_mods};

/// Rows shown at once.
pub const VISIBLE: usize = 11;

/// Whether the menu is on: unless `VICTORY_MENU=0`.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_MENU").is_none_or(|v| v != "0") && trainer_env()
    })
}

/// `VICTORY_TRAINER` as the environment gives it, read live each time:
/// on unless set to `0`, `OFF`, `false` or `no` (any case). Reading it
/// per call is cheap and keeps the check honest.
fn trainer_env() -> bool {
    std::env::var_os("VICTORY_TRAINER").is_none_or(|v| {
        !matches!(
            v.to_string_lossy().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

/// The Settings page's own switch for this run (the env var cannot
/// change under a running process; this can).
static TRAINER_ON: AtomicBool = AtomicBool::new(true);

/// The FPS panel's switch (`display.panel`): the menu's own, always there.
static FPS_HUD_ON: AtomicBool = AtomicBool::new(false);

/// Whether the trainer's cheats may run this instant: `VICTORY_TRAINER`
/// allows it and the Settings switch is on. The menu itself stays
/// reachable either way, so the switch can be flipped back.
pub fn trainer_enabled() -> bool {
    trainer_env() && TRAINER_ON.load(Ordering::Relaxed)
}

/// Flips the Settings switch (`settings.trainer`).
pub fn set_trainer(on: bool) {
    TRAINER_ON.store(on, Ordering::Relaxed);
}

/// Whether the menu starts open on its first page: `VICTORY_MENU_OPEN=1`
/// (a test that cannot press F5 sees it, and what it keeps from the title,
/// from the first present).
fn opens_at_start(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// The height of the picture presented, for the menu's scale.
static HEIGHT: AtomicU32 = AtomicU32::new(1080);
/// The details panel's switch (`display.details`).
static DETAILS_HUD_ON: AtomicBool = AtomicBool::new(false);
/// The presented picture's size in pixels (w << 32 | h), told by the
/// presenter each tick — the details panel's output resolution.
static OUTPUT: AtomicU64 = AtomicU64::new(0);

/// The presented picture's size, for the details panel's output line.
pub fn set_output(width: u32, height: u32) {
    if width != 0 && height != 0 {
        OUTPUT.store((u64::from(width) << 32) | u64::from(height), Ordering::Relaxed);
    }
}

/// The presented picture's size last told to [`set_output`].
pub(crate) fn output_size() -> Option<(u32, u32)> {
    let packed = OUTPUT.load(Ordering::Relaxed);
    (packed != 0).then(|| ((packed >> 32) as u32, packed as u32))
}

/// The newest picture of the menu and its number.
static PAINTED: Mutex<(u64, Option<Arc<Layers>>)> = Mutex::new((0, None));

/// Whether the menu is open.
pub fn is_open() -> bool {
    knobs::work() & knobs::DRAW != 0
}

/// What a present draws.
pub struct Frame {
    /// Changes whenever the picture does.
    pub version: u64,
    pub layers: Arc<Layers>,
    /// Where its top-left corner goes on the picture, for an overlay that
    /// has its own place (the Lua mods'); `None`: the menu's corner.
    pub origin: Option<(i32, i32)>,
}

/// The height of the picture presented: the menu is painted for it. Told
/// when the presenter is made or its size changes, and by [`frame`].
pub fn set_height(height: u32) {
    if HEIGHT.load(Ordering::Relaxed) != height {
        HEIGHT.store(height, Ordering::Relaxed);
    }
}

/// The menu's picture while it is open, for a present of a picture
/// `height` lines high. A present asks [`knobs::work`] first and comes here
/// only when that says [`knobs::DRAW`].
pub fn frame(height: u32) -> Option<Frame> {
    set_height(height);
    if !is_open() {
        return None;
    }
    let painted = PAINTED.lock().unwrap_or_else(|e| e.into_inner());
    let layers = painted.1.clone()?;
    Some(Frame {
        version: painted.0,
        layers,
        origin: None,
    })
}

/// The height of the picture presented last told to [`set_height`].
pub(crate) fn height() -> u32 {
    HEIGHT.load(Ordering::Relaxed)
}

/// The scale for a picture `height` lines high.
pub fn scale_for(height: u32) -> f32 {
    (height.max(1) as f32 / 1080.0 * knobs::MENU_SCALE.get()).max(0.25)
}

/// Starts the menu's thread (once; nothing when disabled or off Windows).
/// The presenter calls it when it is made.
pub fn start() {
    static STARTED: Once = Once::new();
    if !enabled() {
        return;
    }
    STARTED.call_once(|| {
        #[cfg(windows)]
        crate::game::start_test_commands();
        knobs::FPS_HUD.provide(
            || FPS_HUD_ON.load(Ordering::Relaxed),
            |on| {
                FPS_HUD_ON.store(on, Ordering::Relaxed);
                Ok(())
            },
        );
        knobs::DETAILS_HUD.provide(
            || DETAILS_HUD_ON.load(Ordering::Relaxed),
            |on| {
                DETAILS_HUD_ON.store(on, Ordering::Relaxed);
                Ok(())
            },
        );
        // The saved settings (`CptnTrainer-Setting.txt`): the panels and
        // the log toggle back on as they were left; the menu's position
        // loads on its first read.
        let saved = crate::settings::load();
        let _ = knobs::FPS_HUD.set(crate::settings::flag(&saved, "fps_panel"));
        let _ = knobs::DETAILS_HUD.set(crate::settings::flag(&saved, "details_panel"));
        // Logs default on; only an explicit 0/false/off turns them off.
        crate::settings::set_logs(
            !crate::settings::get(&saved, "logs").is_some_and(|v| matches!(v, "0" | "false" | "off")),
        );
        #[cfg(windows)]
        {
            crate::game::start();
            let _ = std::thread::Builder::new()
                .name("victory-menu".into())
                .spawn(run);
            let _ = std::thread::Builder::new()
                .name("victory-fps-hud".into())
                .spawn(hud);
        }
    });
}

/// The system's RAM in use and installed, GB (0, 0 when unreadable).
#[cfg(windows)]
fn system_ram_gb() -> (f64, f64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid struct of its declared size.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.ullTotalPhys == 0 {
        return (0.0, 0.0);
    }
    (
        (m.ullTotalPhys - m.ullAvailPhys) as f64 / 1e9,
        m.ullTotalPhys as f64 / 1e9,
    )
}

/// One value of the game's own saved settings
/// (`%LOCALAPPDATA%\victory\victory-settings.txt`, `KEY=VALUE` lines,
/// `#` comments, an empty value unset) — re-read on every call: the
/// file is small and the panel asks twice a second, so a change the
/// F1 menu just wrote shows at once. The process's own environment
/// wins when it carries the key (what the engine was launched with).
#[cfg(windows)]
fn game_setting(key: &str) -> Option<String> {
    if let Ok(v) = std::env::var(key) {
        let v = v.trim().to_owned();
        if !v.is_empty() {
            return Some(v);
        }
    }
    let path = crate::settings::dir()
        .parent()
        .map(|d| d.join("victory-settings.txt"))?;
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

/// The processor's share of the system's time, 0 to 100 (from the last
/// sample; the first is 0).
#[cfg(windows)]
fn cpu_percent() -> f32 {
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let mut idle = std::mem::MaybeUninit::<windows_sys::Win32::Foundation::FILETIME>::uninit();
    let mut kern = std::mem::MaybeUninit::<windows_sys::Win32::Foundation::FILETIME>::uninit();
    let mut user = std::mem::MaybeUninit::<windows_sys::Win32::Foundation::FILETIME>::uninit();
    // SAFETY: three out-pointers to FILETIMEs.
    if unsafe { GetSystemTimes(idle.as_mut_ptr(), kern.as_mut_ptr(), user.as_mut_ptr()) } == 0 {
        return 0.0;
    }
    let t = |ft: std::mem::MaybeUninit<windows_sys::Win32::Foundation::FILETIME>| -> u64 {
        let ft = unsafe { ft.assume_init() };
        (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
    };
    let (idle, kern, user) = (t(idle), t(kern), t(user));
    static LAST: std::sync::Mutex<Option<(u64, u64, u64)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let busy = kern + user - idle;
    let total = kern + user;
    let pct = match *last {
        Some((_, pb, pt)) if total > pt => {
            let d_busy = busy - pb;
            let d_total = total - pt;
            if d_total > 0 { (d_busy as f64 / d_total as f64 * 100.0) as f32 } else { 0.0 }
        }
        _ => 0.0,
    };
    *last = Some((idle, busy, total));
    pct
}

/// A labelled row of the details panel: the name dim at `x`, the value
/// bright at `vx` — the columns the panel measured.
#[cfg(windows)]
fn row(cmds: &mut Vec<crate::overlay::Cmd>, x: f32, y: f32, vx: f32, label: &str, value: &str) {
    use crate::overlay::Cmd;
    cmds.push(Cmd::Text {
        x,
        y,
        text: label.into(),
        size: 14.0,
        colour: [150, 145, 165, 255],
    });
    cmds.push(Cmd::Text {
        x: vx,
        y,
        text: value.into(),
        size: 14.0,
        colour: [238, 230, 244, 255],
    });
}

/// A separator between the details panel's sections: a thin orange line.
#[cfg(windows)]
fn separator(cmds: &mut Vec<crate::overlay::Cmd>, x: f32, y: f32, w: f32) {
    cmds.push(crate::overlay::Cmd::Rect {
        x,
        y,
        w,
        h: 1.0,
        colour: [255, 140, 40, 160],
    });
}

/// The FPS panel's thread: twice a second it publishes the corner drawing
/// ([`crate::overlay`]) while `display.panel` is on, and clears it when
/// off; `display.details` adds the big diagnostic readout under it.
#[cfg(windows)]
fn hud() {
    use crate::overlay::{Cmd, publish};
    use crate::probe;
    // The boot note: once per launch, a dozen seconds — how to open the
    // trainer, in plain white at the top left like the FPS panel.
    let mut boot_until = Some(Instant::now() + Duration::from_secs(17));
    let mut last = Instant::now();
    let mut seen = knobs::frames();
    let mut seen_fg = knobs::fg_frames();
    let mut was_on = false;
    let mut was_fps = false;
    let mut was_details = false;
    let mut last_diag = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32().max(0.001);
        let fps_on = FPS_HUD_ON.load(Ordering::Relaxed);
        let details_on = DETAILS_HUD_ON.load(Ordering::Relaxed);
        if fps_on != was_fps || details_on != was_details {
            diag(&format!("hud: fps_panel={fps_on} details_panel={details_on}"));
            was_fps = fps_on;
            was_details = details_on;
        }
        // The wire only while a panel is on: the producer refreshes its
        // slow fields for `wanted`, nothing otherwise.
        probe::want(fps_on || details_on);
        let wire = if fps_on || details_on {
            probe::snapshot()
        } else {
            None
        };
        // Native FPS: the wire's present count across modules (the DLL's
        // own counters are fed by nothing), else this module's.
        let (frames, fg_frames) = wire
            .map(|w| (w.frames, w.fg_frames))
            .unwrap_or_else(|| (knobs::frames(), knobs::fg_frames()));
        let fps = (frames - seen) as f32 / dt;
        let fg_fps = (fg_frames - seen_fg) as f32 / dt;
        last = now;
        seen = frames;
        seen_fg = fg_frames;
        // Once in a while: what the FPS panel is actually fed, so a
        // stuck counter shows in the log instead of guessing.
        if now.duration_since(last_diag) > Duration::from_secs(10) {
            last_diag = now;
            diag(&format!(
                "hud: fps={fps:.0} fg={fg_fps:.0} frames={frames} fg_frames={fg_frames} wire={}",
                wire.is_some()
            ));
        }
        let boot = boot_until.is_some_and(|t| now < t);
        if boot_until.is_some_and(|t| now >= t) {
            boot_until = None;
        }
        if !fps_on && !details_on && !boot {
            if was_on {
                publish(&[]);
                was_on = false;
            }
            continue;
        }
        was_on = true;
        let mut cmds = Vec::new();
        if boot {
            // Plain white, top left — no banner, nothing in the way.
            cmds.push(Cmd::Text {
                x: 16.0,
                y: 14.0,
                text: "Press F5 or on your controller Hold left pad button 2s".into(),
                size: 18.0,
                colour: [255, 255, 255, 255],
            });
        }
        if fps_on {
            // Only the rates: native FPS, and the generated one while
            // frame generation puts more frames on screen. The box hugs
            // its text, measured on the glyph atlas.
            let fps_text = if frames == 0 {
                // No frame counter reaches a bare injected DLL: « - »
                // rather than a misleading 0.
                "- FPS".to_owned()
            } else {
                format!("{fps:.0} FPS")
            };
            let fg = (fg_fps > 1.0).then(|| format!("FG {fg_fps:.0} FPS"));
            let w = (text_w(&fps_text, 22.0) + 18.0)
                .max(fg.as_deref().map_or(0.0, |t| text_w(t, 15.0) + 18.0))
                .max(64.0);
            let h = if fg.is_some() { 68.0 } else { 46.0 };
            cmds.extend([
                Cmd::Rect {
                    x: 24.0,
                    y: 48.0,
                    w,
                    h,
                    colour: [12, 10, 18, 165],
                },
                Cmd::Text {
                    x: 32.0,
                    y: 56.0,
                    text: fps_text,
                    size: 22.0,
                    colour: [255, 190, 110, 255],
                },
            ]);
            if let Some(text) = fg {
                cmds.push(Cmd::Text {
                    x: 32.0,
                    y: 84.0,
                    text,
                    size: 15.0,
                    colour: [140, 220, 255, 255],
                });
            }
        }
        if details_on {
            // A panic here must not kill this thread: the FPS panel and
            // the rest of the HUD share it — it is skipped, logged once.
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                details_panel(&mut cmds, wire.as_ref());
            }));
            if built.is_err() {
                static PANICKED: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if !PANICKED.swap(true, Ordering::Relaxed) {
                    diag("hud: the details panel panicked — skipped, the rest goes on");
                }
            }
        }
        publish(&cmds);
    }
}

/// `text`'s width in 1080-line units at `size`, measured on the body
/// glyph atlas (built once per pixel size, then cached).
#[cfg(windows)]
fn text_w(text: &str, size: f32) -> f32 {
    use crate::font::{Atlas, Face};
    use std::collections::HashMap;
    use std::sync::Mutex;
    static ATLASES: Mutex<Option<HashMap<u32, Atlas>>> = Mutex::new(None);
    let scale = (height() as f32 / 1080.0).clamp(0.25, 8.0);
    let px = (size.clamp(6.0, 200.0) * scale).round().max(6.0) as u32;
    let mut atlases = ATLASES.lock().unwrap_or_else(|e| e.into_inner());
    let map = atlases.get_or_insert_with(HashMap::new);
    let atlas = map
        .entry(px)
        .or_insert_with(|| system_fonts().atlas(Face::Body, px));
    atlas.measure(text) as f32 / scale
}

/// The big diagnostic readout: components once, the live shares, the
/// console/build (once ever), the picture's treatment, the GPU's counters
/// and the panel's own cost — sections of `label | value` rows sized to
/// their content, from the wire and this machine's own queries, at the
/// HUD thread's twice-a-second tick and nothing more.
#[cfg(windows)]
fn details_panel(cmds: &mut Vec<crate::overlay::Cmd>, wire: Option<&crate::probe::Wire>) {
    use crate::overlay::Cmd;
    let p0 = Instant::now();
    let comp = crate::sysinfo::components();
    let env = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("off"))
    };
    let on = |key: &str| env(key).is_some();
    let mut sections: Vec<Vec<(String, String)>> = Vec::new();

    // Section 1 — the machine's components (once).
    let mut s = Vec::new();
    if !comp.cpu_name.is_empty() {
        s.push(("CPU".into(), format!("{} - {}c", comp.cpu_name, comp.cpu_cores)));
    }
    if !comp.gpu_name.is_empty() {
        s.push((
            "GPU".into(),
            if comp.gpu_vram_gb > 0.0 {
                format!("{} - {:.0} GB", comp.gpu_name, comp.gpu_vram_gb)
            } else {
                comp.gpu_name.clone()
            },
        ));
    }
    if comp.ram_total_gb > 0.0 {
        let kind = if comp.ram_kind.is_empty() {
            String::new()
        } else {
            format!(" {}", comp.ram_kind)
        };
        let mts = if comp.ram_mts != 0 {
            format!(" {} MT/s", comp.ram_mts)
        } else {
            String::new()
        };
        s.push(("RAM".into(), format!("{:.0} GB{}{}", comp.ram_total_gb, kind, mts)));
    }
    sections.push(s);

    // Section 2 — the live shares (per tick).
    let mut s = vec![("CPU load".to_owned(), format!("{:.0} %", cpu_percent()))];
    s.push((
        "GPU 3D render".into(),
        crate::sysinfo::gpu3d_percent()
            .map(|v| format!("{v:.0} %"))
            .unwrap_or_else(|| "-".into()),
    ));
    let used_gb = crate::sysinfo::gpu_vram_used_gb();
    let vram = if let Some(w) = wire {
        if w.vram_budget_gb > 0.0 {
            format!("{:.1} / {:.1} GB", w.vram_used_gb, w.vram_budget_gb)
        } else if let Some(u) = used_gb {
            match comp.gpu_vram_gb {
                g if g > 0.0 => format!("{u:.1} / {g:.0} GB"),
                _ => format!("{u:.1} GB"),
            }
        } else if comp.gpu_vram_gb > 0.0 {
            format!("- / {:.0} GB", comp.gpu_vram_gb)
        } else {
            "-".into()
        }
    } else if let Some(u) = used_gb {
        match comp.gpu_vram_gb {
            g if g > 0.0 => format!("{u:.1} / {g:.0} GB"),
            _ => format!("{u:.1} GB"),
        }
    } else if comp.gpu_vram_gb > 0.0 {
        format!("- / {:.0} GB", comp.gpu_vram_gb)
    } else {
        "-".into()
    };
    s.push(("GPU VRAM".into(), vram));
    let (ram_used, ram_total) = system_ram_gb();
    s.push((
        "RAM used".into(),
        if ram_total > 0.0 {
            format!("{ram_used:.1} / {ram_total:.1} GB")
        } else {
            "-".into()
        },
    ));
    sections.push(s);

    // Section 3 — console and build: once ever. The console comes from
    // the wire's producer when there is one, else the game's saved
    // settings file, else the engine's own environment variable.
    let mut s = Vec::new();
    let console = wire
        .and_then(|w| w.console())
        .or_else(|| {
            game_setting("VICTORY_MENU_CONSOLE").map(|v| match v.as_str() {
                "series-s" => "Series S".to_owned(),
                "series-x" => "Series X".to_owned(),
                _ => v,
            })
        })
        .or_else(|| env("VICTORY_CONSOLE"))
        .unwrap_or_else(|| "-".into());
    s.push(("Console".into(), console));
    if let Some(build) = crate::game::title_build() {
        s.push(("Build".into(), build));
    }
    sections.push(s);

    // Section 4 — the picture's treatment.
    let mut s = Vec::new();
    let scene = wire.and_then(|w| w.scene());
    s.push((
        "Scene res".into(),
        scene.map(|(a, b)| format!("{a}x{b}")).unwrap_or_else(|| "-".into()),
    ));
    let output = wire.and_then(|w| w.output());
    s.push((
        "Output res".into(),
        output.map(|(a, b)| format!("{a}x{b}")).unwrap_or_else(|| "-".into()),
    ));
    let upscaler = wire
        .and_then(|w| w.upscaler())
        .or_else(|| game_setting("VICTORY_MENU_DLSS").map(|v| format!("DLSS - {v}")))
        .or_else(|| {
            if on("VICTORY_FSR_UPSCALE") {
                Some("FSR".to_owned())
            } else if on("VICTORY_DLSS") {
                Some("DLSS".to_owned())
            } else {
                None
            }
        })
        .unwrap_or_default();
    s.push((
        "Upscaler".into(),
        if upscaler.is_empty() { "-".into() } else { upscaler },
    ));
    let fg = wire
        .and_then(|w| w.framegen())
        .or_else(|| {
            if let Some(m) = game_setting("VICTORY_MENU_FRAMEGEN").filter(|v| v != "0") {
                let t = game_setting("VICTORY_MENU_FG_TYPE").unwrap_or_else(|| "dlss".into());
                Some(format!(
                    "{} FG x{}",
                    if t.eq_ignore_ascii_case("fsr") { "FSR" } else { "DLSS" },
                    m
                ))
            } else if on("VICTORY_FSR_FRAMEGEN") {
                Some("FSR FG".to_owned())
            } else if on("VICTORY_FRAMEGEN") {
                Some("DLSS FG".to_owned())
            } else {
                None
            }
        })
        .unwrap_or_default();
    s.push((
        "Frame gen".into(),
        if fg.is_empty() { "-".into() } else { fg },
    ));
    let rt_on = match wire.map(|w| w.rt) {
        Some(rt) if rt != 0 => rt == 2,
        _ => game_setting("VICTORY_HW_RT")
            .map(|v| v != "0")
            .unwrap_or_else(|| on("VICTORY_HW_RT")),
    };
    s.push(("Ray tracing".into(), if rt_on { "on".into() } else { "off".into() }));
    sections.push(s);

    // Section 5 — misc: frame time and the window's size.
    let mut s = vec![(
        "Frame".into(),
        wire.filter(|w| w.frame_ms >= 0.0)
            .map(|w| format!("{:.1} ms", w.frame_ms))
            .unwrap_or_else(|| "-".into()),
    )];
    let window = output_size();
    s.push((
        "Window res".into(),
        window.map(|(a, b)| format!("{a}x{b}")).unwrap_or_else(|| "-".into()),
    ));
    sections.push(s);

    // Section 6 — the panel's own cost, timed as it was built.
    sections.push(vec![(
        "Panel".into(),
        format!("{:.1} ms", p0.elapsed().as_secs_f32() * 1e3),
    )]);

    // The panel hugs its content: the widest label and value measured on
    // the real glyph atlas, the height the rows and separators exactly.
    let x = 24.0;
    let pad = 14.0;
    let gap = 22.0;
    let line = 21.0;
    let mut label_w = 0.0f32;
    let mut value_w = 0.0f32;
    for section in &sections {
        for (label, value) in section {
            label_w = label_w.max(text_w(label, 14.0));
            value_w = value_w.max(text_w(value, 14.0));
        }
    }
    let title_w = text_w("CptnTrainer Details", 15.0) * 1.15;
    let w = (pad + label_w + gap + value_w + pad).max(20.0 + title_w);
    let value_x = x + pad + label_w + gap;
    let inner_w = w - 2.0 * pad;
    let rows: usize = sections.iter().map(Vec::len).sum();
    let seps = sections.len().saturating_sub(1) as f32;
    let h = 38.0 + line * rows as f32 + 19.0 * seps + 12.0;

    let mut y = 160.0;
    cmds.push(Cmd::Rect {
        x,
        y,
        w,
        h,
        colour: [10, 8, 16, 150],
    });
    // GTA6 violet header band.
    cmds.push(Cmd::Rect {
        x,
        y,
        w,
        h: 30.0,
        colour: [88, 36, 150, 190],
    });
    cmds.push(Cmd::Text {
        x: x + 12.0,
        y: y + 7.0,
        text: "CptnTrainer Details".into(),
        size: 15.0,
        colour: [255, 220, 190, 255],
    });
    y += 38.0;
    for (si, section) in sections.iter().enumerate() {
        for (label, value) in section {
            row(cmds, x + pad, y, value_x, label, value);
            y += line;
        }
        if si + 1 < sections.len() {
            y += 6.0;
            separator(cmds, x + pad, y, inner_w);
            y += 13.0;
        }
    }
}

/// The first time the menu opens it says how to open it next time; a
/// marker in the actions folder keeps the note to once, ever.
fn welcome_once(menu: &mut crate::model::Menu) {
    let marker = crate::settings::dir().join("welcomed");
    if marker.exists() {
        return;
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::write(&marker, b"seen").is_ok() {
        menu.set_notice(Some("F5 - or hold D-pad LEFT 2s - trainer".into()));
    }
}

/// The menu, its backend and the fonts at the scale painted last.
pub struct App {
    pub menu: Menu,
    pub backend: VIctory,
    fonts: Option<Fonts>,
    source: Box<dyn FontSource + Send>,
    last: Option<(View, f32)>,
    painted_at: Option<Instant>,
    /// The generation of the Lua mods' pages the menu was made from.
    mods_seen: u64,
}

impl App {
    pub fn new(source: Box<dyn FontSource + Send>) -> App {
        App {
            mods_seen: crate::mods::generation(),
            menu: Menu::new(pages_with_mods(), VISIBLE),
            backend: VIctory::new(Box::new(Player::default())),
            fonts: None,
            source,
            last: None,
            painted_at: None,
        }
    }

    /// Takes in the Lua mods' pages if they changed; whether they did.
    pub fn refresh_mods(&mut self) -> bool {
        let now = crate::mods::generation();
        if now == self.mods_seen {
            return false;
        }
        self.mods_seen = now;
        self.menu.replace_pages(pages_with_mods(), MODS + 1);
        true
    }

    /// Applies `input`; whether something changed.
    pub fn handle(&mut self, input: Input) -> bool {
        self.menu.handle(input, &mut self.backend)
    }

    /// A new picture if the view or the scale changed since the last.
    pub fn repaint(&mut self, scale: f32) -> Option<Layers> {
        let view = self.menu.view(&self.backend);
        if self
            .last
            .as_ref()
            .is_some_and(|(v, s)| *v == view && *s == scale)
        {
            return None;
        }
        if self.fonts.as_ref().is_none_or(|f| f.scale != scale) {
            self.fonts = Some(Fonts::new(&*self.source, scale));
        }
        let layers = paint(&view, self.fonts.as_ref()?);
        self.last = Some((view, scale));
        self.painted_at = Some(Instant::now());
        Some(layers)
    }
}

/// The system's fonts where there are, else the dot font.
pub fn system_fonts() -> Box<dyn FontSource + Send> {
    #[cfg(windows)]
    return Box::new(crate::gdi::Gdi);
    #[cfg(not(windows))]
    Box::new(crate::font::Dots)
}

/// A picture of the menu after `inputs` (it is opened first), at `scale`:
/// for previews.
pub fn preview(inputs: &[Input], scale: f32) -> Layers {
    let mut app = App::new(system_fonts());
    app.handle(Input::Toggle);
    for &i in inputs {
        app.handle(i);
    }
    app.repaint(scale).expect("a first picture")
}

/// A diagnostic line in `CptnTrainer.log` (menu thread events),
/// only while the Logs toggle is on.
#[cfg(windows)]
fn diag(line: &str) {
    if !crate::settings::logs_on() {
        return;
    }
    use std::io::Write as _;
    let path = crate::settings::log_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let s = t.as_secs();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            f,
            "{:02}:{:02}:{:02}.{:03} menu: {line}",
            s / 3600 % 24,
            s / 60 % 60,
            s % 60,
            t.subsec_millis()
        );
    }
}

/// Once per run: every `VICTORY_*` (and a few renderer-ish) variable of
/// this process's environment, and the config-looking files next to the
/// injected exe — the live sources the details panel can read, dumped so
/// the log shows what is actually there.
#[cfg(windows)]
fn diag_env() {
    let mut vars: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            let k = k.to_ascii_uppercase();
            k.contains("VICTORY") || k.contains("DLSS") || k.contains("FSR") || k.contains("RES")
        })
        .collect();
    vars.sort();
    for (k, v) in vars {
        diag(&format!("env {k}={v}"));
    }
    // The injected exe's own folder: config files the game may keep.
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(dir) = exe.parent() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if [".ini", ".cfg", ".json", ".txt", ".yaml", ".toml"]
                    .iter()
                    .any(|ext| name.ends_with(ext))
                {
                    diag(&format!("game dir file: {}", e.file_name().to_string_lossy()));
                }
            }
        }
    }
}

/// The thread: samples, moves, paints.
#[cfg(windows)]
fn run() {
    diag("menu thread up");
    diag_env();
    let mut app = App::new(system_fonts());
    if opens_at_start(std::env::var_os("VICTORY_MENU_OPEN").as_deref()) {
        app.handle(Input::Toggle);
    }
    let mut keys = Keys::default();
    let mut pads = crate::poll::Pads::default();
    let mut version = 0u64;
    // The d-pad's left held this long opens the menu (only while it is
    // closed, so it does not fight the menu's own navigation).
    let mut pad_left_down: Option<Instant> = None;
    let mut pad_left_fired = false;
    let mut was_open = false;
    loop {
        let now = Instant::now();
        // The keyboard is read with one of our windows in front, and not
        // while something else of ours has it (the F1 settings menu).
        let focused = crate::poll::focused() && !knobs::keyboard_elsewhere();
        let pad = pads.buttons();
        let held = if focused {
            Held::of_keys(crate::poll::held_keys())
        } else {
            Held::default()
        };
        let held = held.union(Held::of_pad(pad));
        let mut changed = false;
        if pad & crate::input::PAD_LEFT != 0 && !app.menu.is_open() {
            let down = *pad_left_down.get_or_insert(now);
            if !pad_left_fired && now.duration_since(down) >= Duration::from_millis(800) {
                pad_left_fired = true;
                changed |= app.handle(Input::Toggle);
            }
        } else {
            pad_left_down = None;
            pad_left_fired = false;
        }
        for input in keys.step(held, now) {
            changed |= app.handle(input);
        }
        changed |= app.refresh_mods();
        let open = app.menu.is_open();
        if open && !was_open {
            welcome_once(&mut app.menu);
            diag("menu open");
        } else if !open && was_open {
            diag("menu closed");
        }
        was_open = open;
        // Closed: presents stop drawing at once. Opened: once its picture
        // is painted (below), so no present shows the one from last time.
        if !open && is_open() {
            knobs::set_work(knobs::DRAW, false);
        }
        if open {
            // Things change behind the menu too (F3, a screenshot saved):
            // looked at twice a second.
            let stale = app
                .painted_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(500));
            if changed
                || stale
                || app
                    .last
                    .as_ref()
                    .is_some_and(|(_, s)| *s != scale_for(HEIGHT.load(Ordering::Relaxed)))
            {
                if let Some(layers) = app.repaint(scale_for(HEIGHT.load(Ordering::Relaxed))) {
                    version += 1;
                    *PAINTED.lock().unwrap_or_else(|e| e.into_inner()) =
                        (version, Some(Arc::new(layers)));
                } else {
                    app.painted_at = Some(Instant::now());
                }
            }
            if !is_open() {
                knobs::set_work(knobs::DRAW, true);
            }
        }
        std::thread::sleep(Duration::from_millis(if open { 8 } else { 16 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_is_painted_and_repaints_only_on_change() {
        let mut app = App::new(Box::new(crate::font::Dots));
        app.handle(Input::Toggle);
        assert!(app.repaint(1.0).is_some());
        assert!(app.repaint(1.0).is_none());
        app.handle(Input::Down);
        let l = app.repaint(1.0).unwrap();
        assert_eq!((l.highlight, l.rows), (1, 10));
        assert!(app.repaint(1.5).is_some(), "a new scale paints again");
    }

    #[test]
    fn only_one_asks_for_the_menu_open_at_start() {
        use std::ffi::OsStr;
        assert!(opens_at_start(Some(OsStr::new("1"))));
        assert!(!opens_at_start(Some(OsStr::new("0"))));
        assert!(!opens_at_start(Some(OsStr::new(""))));
        assert!(!opens_at_start(None));
        // What the thread does then: the first page, open, painted.
        let mut app = App::new(Box::new(crate::font::Dots));
        app.handle(Input::Toggle);
        assert!(app.menu.is_open() && app.menu.depth() == 0);
        assert_eq!(app.repaint(1.0).map(|l| l.page), Some(0));
    }

    #[test]
    fn scale_follows_the_picture() {
        let _one = knobs::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        knobs::MENU_SCALE.set(1.0);
        assert_eq!(scale_for(2160), 2.0);
        assert_eq!(scale_for(1080), 1.0);
    }
}
