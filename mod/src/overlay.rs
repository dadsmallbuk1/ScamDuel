//! The on-screen part of the DLL: two layered windows — one for the trainer
//! menu ([`victory_menu::frame`]), one for the mods' and FPS panel's
//! drawings ([`victory_menu::overlay::frame`]) — following the game's
//! window and fed only when there is something new to show. Both are
//! click-through and topmost, so the game keeps the mouse and the picture
//! underneath shows through the transparent pixels.
//!
//! The menu's own thread does the input, the painting and the cheats; this
//! thread only moves pixels and windows, and takes the screenshots asked
//! for.

use std::cell::RefCell;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use victory_menu::knobs;
use victory_menu::paint::{self, Layers};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    ClientToScreen, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetStockObject,
    ReleaseDC, SRCCOPY, SelectObject, BitBlt, CreateDIBSection, HBITMAP, HDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::hooks;

// `PrintWindow` (user32) — windows-sys 0.61 does not export it.
// `flags` 2 is `PW_RENDERFULLCONTENT`.
#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> BOOL;
}

/// How often the loop looks at the game's window and the menu's work.
const TICK: Duration = Duration::from_millis(8);
/// How often the game's window is found again (its rect can change).
const FIND_EVERY: Duration = Duration::from_millis(500);
/// The highlight band's slide is given up after this (as the GPU's).
const AWAY: f32 = 0.25;

/// The class both surfaces share.
const CLASS: &[u16] = &[
    b'V' as u16, b'I' as u16, b'C' as u16, b'T' as u16, b'R' as u16, b'Y' as u16, 0,
];

thread_local! {
    /// The largest window `visit` kept for [`GameWindow::find`].
    static LAST: RefCell<Option<(HWND, i32)>> = const { RefCell::new(None) };
}

/// One layered window and the bitmap it shows.
struct Surface {
    hwnd: HWND,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u8,
    width: i32,
    height: i32,
    /// Where it was last put, in screen pixels.
    at: (i32, i32),
    /// The highlight band's sliding position and what it was placed for.
    band: f32,
    place: (usize, usize, usize),
    last: Option<Instant>,
    /// The picture version last uploaded.
    shown: u64,
}

impl Surface {
    fn new(title: &str) -> Option<Surface> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                CLASS.as_ptr(),
                wide(title).as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            ShowWindow(hwnd, SW_HIDE);
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            Some(Surface {
                hwnd,
                dc,
                dib: std::ptr::null_mut(),
                bits: std::ptr::null_mut(),
                width: 0,
                height: 0,
                at: (i32::MIN, i32::MIN),
                band: 0.0,
                place: (usize::MAX, 0, 0),
                last: None,
                shown: 0,
            })
        }
    }

    /// Makes the bitmap `width`x`height` pixels if it is not already.
    /// # Safety
    /// This thread only.
    unsafe fn fit(&mut self, width: u32, height: u32) {
        if self.width == width as i32 && self.height == height as i32 {
            return;
        }
        if !self.dib.is_null() {
            // Let go of the old bitmap before it is deleted (a bitmap
            // selected into a DC cannot be).
            SelectObject(self.dc, GetStockObject(0));
            DeleteObject(self.dib);
            self.dib = std::ptr::null_mut();
            self.bits = std::ptr::null_mut();
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width as i32;
        // Negative: the rows run top to bottom, as the painter's do.
        info.bmiHeader.biHeight = -(height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            self.dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if dib.is_null() {
            self.width = 0;
            self.height = 0;
            return;
        }
        SelectObject(self.dc, dib);
        self.dib = dib;
        self.bits = bits.cast();
        self.width = width as i32;
        self.height = height as i32;
    }

    /// The band's top on this frame: snapped on a new page, scroll or a
    /// reopened menu, else sliding (as the GPU's record does).
    fn band_top(&mut self, layers: &Layers) -> f32 {
        let to = layers.band_top() as f32;
        let place = (layers.page, layers.scroll, layers.depth);
        let now = Instant::now();
        match self.last.map(|last| (now - last).as_secs_f32()) {
            Some(dt) if place == self.place && dt < AWAY => {
                self.band += (to - self.band) * (1.0 - (-dt.min(0.1) * 28.0).exp());
                if (to - self.band).abs() < 0.5 {
                    self.band = to;
                }
            }
            _ => self.band = to,
        }
        self.place = place;
        self.last = Some(now);
        self.band
    }

    /// Puts `layers` (picture `version`) on the window at screen point `at`.
    /// Uploads only when the picture, the place or the sliding band moved;
    /// returns whether the band still slides (the caller comes back).
    /// # Safety
    /// This thread only.
    unsafe fn present(
        &mut self,
        layers: &Layers,
        version: u64,
        at: (i32, i32),
    ) -> bool {
        let band = self.band_top(layers);
        let band_end = band + layers.row_height as f32;
        let animating = layers.rows > 0 && (band - layers.band_top() as f32).abs() > 0.5;
        let moved = at != self.at
            || self.width != layers.width as i32
            || self.height != layers.height as i32;
        if !moved && self.shown == version && !animating {
            return animating;
        }
        self.fit(layers.width, layers.height);
        if self.bits.is_null() {
            return animating;
        }
        ShowWindow(self.hwnd, SW_SHOWNA);
        composite(self.bits, layers, (band, band_end));
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let dst = POINT { x: at.0, y: at.1 };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            self.hwnd,
            std::ptr::null_mut(),
            &dst,
            &size,
            self.dc,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        );
        self.at = at;
        self.shown = version;
        animating
    }

    /// Hides the window.
    fn hide(&mut self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.shown = 0;
        self.at = (i32::MIN, i32::MIN);
    }
}

/// The two surfaces.
struct Overlay {
    menu: Surface,
    mods: Surface,
}

/// The trainer starts here (the DLL's thread): the menu's own threads, the
/// input hooks, the window loop.
pub fn run() {
    unsafe {
        register_class();
        let Some(menu) = Surface::new("VICTory menu") else {
            return;
        };
        let Some(mods) = Surface::new("VICTory overlay") else {
            return;
        };
        // The menu's surface stays above the mods' panels' (both are
        // topmost): the mods' window is inserted right under the menu's,
        // once — reordering every frame would flicker against presents.
        SetWindowPos(
            mods.hwnd,
            menu.hwnd,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        hooks::install();
        knobs::provide_screenshots();
        started();
        victory_menu::start();
        let mut overlay = Overlay { menu, mods };
        let mut game = GameWindow::default();
        let mut last_find = Instant::now() - FIND_EVERY;
        let mut had_window = false;
        loop {
            std::thread::sleep(TICK);
            if last_find.elapsed() >= FIND_EVERY {
                last_find = Instant::now();
                game.find();
                // Modules loaded since (the pads' dll on first use).
                hooks::ensure();
                match (had_window, game.rect) {
                    (false, Some((_, _, w, h))) => {
                        had_window = true;
                        log(&format!("game window found {w}x{h}"));
                    }
                    (true, None) => {
                        had_window = false;
                        log("game window lost");
                    }
                    _ => {}
                }
            }
            let Some(rect) = game.rect else {
                overlay.menu.hide();
                overlay.mods.hide();
                continue;
            };
            let height = rect.3.max(1);
            victory_menu::set_height(height);
            victory_menu::set_output(rect.2, height);
            let work = victory_menu::work();
            if work & knobs::SHOT != 0 {
                // Out of the shot: the surfaces would photograph themselves.
                overlay.menu.hide();
                overlay.mods.hide();
                shot(game.hwnd, rect);
            }
            // The menu: shown while open, repainted when its picture, its
            // place or the sliding band changed.
            let mut shown_now = false;
            if victory_menu::is_open()
                && let Some(frame) = victory_menu::frame(height)
            {
                let scale = frame.layers.scale;
                let (left, top) = paint::origin();
                let at = (
                    rect.0 + (left * scale).round() as i32,
                    rect.1 + (top * scale).round() as i32,
                );
                overlay.menu.present(&frame.layers, frame.version, at);
                shown_now = true;
            } else {
                overlay.menu.hide();
            }
            // The mods' and FPS panel's drawing, on its own origin.
            let mut mods_now = false;
            if work & knobs::LUA_DRAW != 0
                && let Some(frame) = victory_menu::overlay::frame()
            {
                let at = match frame.origin {
                    Some((x, y)) => (rect.0 + x, rect.1 + y),
                    None => (rect.0, rect.1),
                };
                overlay.mods.present(&frame.layers, frame.version, at);
                mods_now = true;
            } else {
                overlay.mods.hide();
            }
            // Z-order, kept like fixed indexes: the menu on top of the
            // panels' surface — the mods' window right under the menu's.
            // Checked, not forced: `GW_HWNDPREV` answers the window above
            // the mods' one; only a real disorder earns a SetWindowPos,
            // so presents never fight a constant reinsert.
            if shown_now && mods_now {
                if GetWindow(overlay.mods.hwnd, GW_HWNDPREV) != overlay.menu.hwnd {
                    SetWindowPos(
                        overlay.mods.hwnd,
                        overlay.menu.hwnd,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE
                            | SWP_NOSIZE
                            | SWP_NOACTIVATE
                            | SWP_NOREDRAW
                            | SWP_NOSENDCHANGING,
                    );
                }
            }
        }
    }
}

/// Copies `layers` into `out` as premultiplied BGRA (what
/// `UpdateLayeredWindow` wants): each row takes the selected layer inside
/// the highlight band, the other outside it.
/// # Safety
/// `out` is the surface's `width`x`height` bitmap; `layers.pixels` holds
/// `height` rows of `2 * width` RGBA pixels.
unsafe fn composite(out: *mut u8, layers: &Layers, band: (f32, f32)) {
    let w = layers.width as usize;
    let h = layers.height as usize;
    let src = layers.pixels.as_ptr();
    for y in 0..h {
        let layer =
            usize::from(layers.rows > 0 && band.0 <= y as f32 && (y as f32) < band.1);
        for x in 0..w {
            // SAFETY: forwarded from this function's contract.
            let p = unsafe { src.add((y * 2 * w + layer * w + x) * 4) };
            // SAFETY: forwarded from this function's contract.
            let d = unsafe { out.add((y * w + x) * 4) };
            unsafe {
                *d = *p.add(2);
                *d.add(1) = *p.add(1);
                *d.add(2) = *p.add(0);
                *d.add(3) = *p.add(3);
            }
        }
    }
}

/// The game's window: its client area's screen rectangle, found again
/// every [`FIND_EVERY`].
#[derive(Default)]
struct GameWindow {
    /// (left, top, width, height) of the client area, screen pixels.
    rect: Option<(i32, i32, u32, u32)>,
    /// The game's window, for PrintWindow captures.
    hwnd: Option<HWND>,
}

impl GameWindow {
    fn find(&mut self) {
        LAST.with(|l| *l.borrow_mut() = None);
        let pid = unsafe { GetCurrentProcessId() };
        unsafe {
            EnumWindows(Some(visit), pid as LPARAM);
        }
        let found = LAST.with(|l| *l.borrow());
        self.rect = found.and_then(|(hwnd, _)| client_rect(hwnd));
        self.hwnd = found.map(|(hwnd, _)| hwnd);
    }
}

/// `EnumWindows`' callback: keeps the largest visible, non-layered window
/// of the process (the trainer's own surfaces are layered; the game's
/// never is).
unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut theirs = 0u32;
    GetWindowThreadProcessId(hwnd, &mut theirs);
    if theirs != lparam as u32
        || IsWindowVisible(hwnd) == 0
        || IsIconic(hwnd) != 0
        || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0
    {
        return 1;
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect) == 0 {
        return 1;
    }
    let area = (rect.right - rect.left) * (rect.bottom - rect.top);
    LAST.with(|l| {
        let mut last = l.borrow_mut();
        if last.is_none_or(|(_, a)| area > a) {
            *last = Some((hwnd, area));
        }
    });
    1
}

/// The client area's screen rectangle of `hwnd`.
fn client_rect(hwnd: HWND) -> Option<(i32, i32, u32, u32)> {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc) == 0 {
            return None;
        }
        let mut corner = POINT { x: rc.left, y: rc.top };
        if ClientToScreen(hwnd, &mut corner) == 0 {
            return None;
        }
        Some((
            corner.x,
            corner.y,
            (rc.right - rc.left).max(0) as u32,
            (rc.bottom - rc.top).max(0) as u32,
        ))
    }
}

/// A screenshot asked for from the menu: the game's client area, saved
/// where the menu said ([`knobs::ask_screenshot`]'s path). The screen
/// DC's BitBlt reads black under a flip-model swapchain, so the game's
/// own window is asked first (PrintWindow renders its content into our
/// bitmap); the screen grab stays the fallback.
fn shot(hwnd: Option<HWND>, rect: (i32, i32, u32, u32)) {
    let Some(path) = knobs::take_screenshot() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match capture(hwnd, rect, &path) {
        Ok(()) => log(&format!("screenshot saved to {}", path.display())),
        Err(why) => log(&format!("screenshot failed: {why}")),
    }
}

/// A line for `CptnTrainer.log` in the trainer's folder, where the
/// menu's own messages go (the DLL has no console of its own) — only
/// while the menu's Logs toggle is on.
pub(crate) fn log(line: &str) {
    if !victory_menu::settings::logs_on() {
        return;
    }
    let path = victory_menu::settings::log_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let s = t.as_secs();
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            f,
            "{:02}:{:02}:{:02}.{:03} trainer-dll: {line}",
            s / 3600 % 24,
            s / 60 % 60,
            s % 60,
            t.subsec_millis()
        );
    }
}

/// A DIB section of `w`x`h` 32-bit pixels selected into a new memory DC;
/// the DC and the section's handle come back with the pixel pointer.
#[cfg(windows)]
struct Dib {
    dc: windows_sys::Win32::Graphics::Gdi::HDC,
    bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    bits: *mut std::ffi::c_void,
}

#[cfg(windows)]
impl Dib {
    /// A top-down (negative height) BGRA bitmap.
    fn new(w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(std::ptr::null_mut(), screen);
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() {
                DeleteDC(dc);
                return None;
            }
            SelectObject(dc, bmp);
            Some(Dib { dc, bmp, bits })
        }
    }
}

#[cfg(windows)]
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// Captures the screen rectangle `rect` to a PNG at `path`. The game's
/// window is asked to render itself into a bitmap first (`PrintWindow`
/// with `PW_RENDERFULLCONTENT`, which sees hardware swapchains the
/// screen DC cannot); the plain screen grab stays the fallback.
fn capture(hwnd: Option<HWND>, rect: (i32, i32, u32, u32), path: &std::path::Path) -> Result<(), String> {
    let (x, y, w, h) = rect;
    let (w, h) = (w as i32, h as i32);
    unsafe {
        let out = Dib::new(w, h).ok_or("no dib")?;
        let mut got = false;
        if let Some(game) = hwnd
            && !game.is_null()
        {
            let mut wrc = RECT::default();
            if GetWindowRect(game, &mut wrc) != 0 {
                let (ww, wh) = (wrc.right - wrc.left, wrc.bottom - wrc.top);
                if let Some(win) = Dib::new(ww, wh)
                    && PrintWindow(game, win.dc, 2) != 0
                {
                    // Where the client area sits inside the window.
                    let mut cr = RECT::default();
                    let (cx, cy) = if GetClientRect(game, &mut cr) != 0 {
                        let mut p = POINT { x: cr.left, y: cr.top };
                        ClientToScreen(game, &mut p);
                        (p.x - wrc.left, p.y - wrc.top)
                    } else {
                        (0, 0)
                    };
                    got = BitBlt(out.dc, 0, 0, w, h, win.dc, cx, cy, SRCCOPY) != 0;
                }
            }
        }
        if !got {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return Err("no screen dc".into());
            }
            got = BitBlt(out.dc, 0, 0, w, h, screen, x, y, SRCCOPY) != 0;
            ReleaseDC(std::ptr::null_mut(), screen);
        }
        if !got {
            return Err("capture failed".into());
        }
        // BGRA -> RGBA for the encoder.
        let pixels = std::slice::from_raw_parts(out.bits.cast::<u8>(), (w * h * 4) as usize);
        let mut rgba = Vec::with_capacity(pixels.len());
        for px in pixels.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        let png = victory_menu::png::encode(w as u32, h as u32, 4, (w * 4) as usize, &rgba);
        std::fs::write(path, png).map_err(|e| e.to_string())
    }
}

/// Registers the surfaces' window class.
fn register_class() {
    unsafe {
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(def_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS.as_ptr(),
        };
        RegisterClassW(&class);
    }
}

unsafe extern "system" fn def_wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// `text` as a null-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The DLL is up (logged once, for the injector's benefit too).
pub(crate) fn started() {
    log("loaded");
}
