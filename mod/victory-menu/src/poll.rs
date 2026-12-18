//! What is held on the host: the menu's keys (with one of this process's
//! windows in front) and the XInput pads.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId};

use crate::input::KEYS;

/// The real `GetAsyncKeyState`/`XInputGetState` addresses, told by the
/// DLL's input hooks: the game's import slots are detoured while the
/// menu is open, so the menu must call the real functions itself.
static REAL_GAKS: AtomicUsize = AtomicUsize::new(0);
static REAL_XINPUT: AtomicUsize = AtomicUsize::new(0);

/// Remembers the real input functions (0: none yet).
pub fn set_real_inputs(gaks: usize, xinput: usize) {
    REAL_GAKS.store(gaks, Ordering::Relaxed);
    REAL_XINPUT.store(xinput, Ordering::Relaxed);
}

/// `GetAsyncKeyState`'s real address when the hooks gave it, else the
/// import (unhooked).
/// # Safety
/// A plain query, like `GetAsyncKeyState` itself.
unsafe fn gak(vk: i32) -> i16 {
    let real = REAL_GAKS.load(Ordering::Relaxed);
    unsafe {
        if real != 0 {
            let f: unsafe extern "system" fn(i32) -> i16 = std::mem::transmute(real);
            return f(vk);
        }
        GetAsyncKeyState(vk)
    }
}

/// `XInputGetState`'s real address when the hooks gave it, else the
/// import (unhooked).
/// # Safety
/// `state` must hold an `XINPUT_STATE`, as for `XInputGetState`.
unsafe fn xinput(index: u32, state: *mut XINPUT_STATE) -> u32 {
    let real = REAL_XINPUT.load(Ordering::Relaxed);
    unsafe {
        if real != 0 {
            let f: unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32 =
                std::mem::transmute(real);
            return f(index, state);
        }
        XInputGetState(index, state)
    }
}

/// Whether the window in front is one of this process's.
pub fn focused() -> bool {
    let mut process = 0;
    // SAFETY: plain queries; a null window gives process 0.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        process == GetCurrentProcessId()
    }
}

/// Width over height of the game's picture: the window in front when it is
/// this process's, else the main monitor (the game runs full screen).
pub fn aspect() -> f32 {
    // SAFETY: plain queries into locals.
    unsafe {
        let w = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(w, &mut process);
        if process == GetCurrentProcessId() {
            let mut r = std::mem::zeroed::<windows_sys::Win32::Foundation::RECT>();
            if GetClientRect(w, &mut r) != 0 && r.bottom - r.top > 100 && r.right - r.left > 100 {
                return (r.right - r.left) as f32 / (r.bottom - r.top) as f32;
            }
        }
        let (cx, cy) = (GetSystemMetrics(0), GetSystemMetrics(1));
        if cx > 0 && cy > 0 { cx as f32 / cy as f32 } else { 16.0 / 9.0 }
    }
}

/// Whether virtual key `vk` is down.
pub fn down(vk: u8) -> bool {
    // SAFETY: a plain query.
    unsafe { gak(i32::from(vk)) < 0 }
}

/// The menu's keys that are down.
pub fn held_keys() -> impl Iterator<Item = u8> {
    KEYS.iter().map(|(vk, _)| *vk).filter(|&vk| down(vk))
}

/// Asking XInput about an empty slot is slow: looked at again this often.
const EMPTY_RECHECK: Duration = Duration::from_secs(1);

/// The pads' buttons, all slots together.
#[derive(Default)]
pub struct Pads {
    empty_until: [Option<Instant>; 4],
}

impl Pads {
    pub fn buttons(&mut self) -> u16 {
        let mut all = 0;
        for slot in 0..4 {
            if self.empty_until[slot].is_some_and(|t| Instant::now() < t) {
                continue;
            }
            let mut state: XINPUT_STATE = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { xinput(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_RECHECK);
                continue;
            }
            all |= state.Gamepad.wButtons;
        }
        all
    }

    /// The buttons, and whether a stick or trigger is pushed past a dead zone.
    pub fn state(&mut self) -> (u16, bool) {
        let mut all = 0;
        let mut moved = false;
        for slot in 0..4 {
            if self.empty_until[slot].is_some_and(|t| Instant::now() < t) {
                continue;
            }
            let mut state: XINPUT_STATE = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { xinput(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_RECHECK);
                continue;
            }
            let g = state.Gamepad;
            all |= g.wButtons;
            let big = |v: i16| i32::from(v).abs() > 12_000;
            moved |= big(g.sThumbLX) || big(g.sThumbLY) || big(g.sThumbRX) || big(g.sThumbRY) || g.bLeftTrigger > 60 || g.bRightTrigger > 60;
        }
        (all, moved)
    }
}
