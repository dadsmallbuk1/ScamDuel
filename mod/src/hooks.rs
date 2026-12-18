//! Keeping the game's input still while the menu is open. The title reads
//! the keyboard through `GetAsyncKeyState` and the pads through
//! `XInputGetState` (victory-hle's gameinput), both imported by every module
//! of this process — so their import tables are pointed at small detours
//! here, in the same process, no code patching:
//!
//! - `GetAsyncKeyState`: while the menu is open, the keys it navigates
//!   with (the arrows, Enter, Backspace, Delete) answer "not down" to the
//!   game; every other key still reaches it.
//! - `XInputGetState`: while the menu is open, the pad's A and B buttons
//!   and its d-pad are masked out of the state — the menu's own; sticks,
//!   triggers and the rest pass through.
//!
//! A module loaded after the install (the XInput dll on its first use)
//! gets its imports patched on the next [`ensure`].

use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::XboxController::XINPUT_STATE;

use crate::overlay::log;

/// `GetAsyncKeyState`'s real address, once found.
static REAL_GAKS: AtomicUsize = AtomicUsize::new(0);
/// `XInputGetState`'s real address, once found.
static REAL_XINPUT: AtomicUsize = AtomicUsize::new(0);

/// Points the imports at the detours (idempotent; [`ensure`] repeats it
/// while something is missing).
pub fn install() {
    ensure();
    log("input hooks installed");
}

/// Again, for the modules loaded since (the pads' dll on its first use):
/// the import tables are small and the patch writes the same detour, so
/// scanning every call is cheap and keeps late modules covered.
pub fn ensure() {
    unsafe {
        let mut gaks = 0usize;
        let mut xinput = 0usize;
        if let Some(addr) = proc("user32.dll", "GetAsyncKeyState") {
            gaks = addr;
            REAL_GAKS.store(addr, Ordering::Relaxed);
            patch_imports("GetAsyncKeyState", gak_detour as *const () as usize);
        }
        for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll", "xinputuap.dll"] {
            if let Some(addr) = proc(dll, "XInputGetState") {
                xinput = addr;
                REAL_XINPUT.store(addr, Ordering::Relaxed);
                patch_imports("XInputGetState", xinput_detour as *const () as usize);
                break;
            }
        }
        // The menu reads the real functions itself: its own import slots
        // are detoured like everyone else's.
        victory_menu::poll::set_real_inputs(gaks, xinput);
    }
}

/// `GetProcAddress` of `name` in the module `dll` (already loaded).
unsafe fn proc(dll: &str, name: &str) -> Option<usize> {
    let module = GetModuleHandleW(wide(dll).as_ptr());
    if module.is_null() {
        return None;
    }
    let c_name = std::ffi::CString::new(name).ok()?;
    let f = GetProcAddress(module, c_name.as_ptr() as *const u8);
    f.map(|f| f as usize)
}

/// `GetAsyncKeyState`, with the menu's own keys answering "up" while it
/// is open — the arrows, Enter, Backspace and Delete the menu navigates
/// with; every other key still reaches the game. The menu reads the real
/// function through `poll`'s own pointer.
#[inline(never)]
unsafe extern "system" fn gak_detour(vk: i32) -> i16 {
    // VK_BACK, VK_RETURN, VK_LEFT..VK_DOWN, VK_DELETE.
    if victory_menu::is_open() && matches!(vk, 0x08 | 0x0D | 0x25..=0x28 | 0x2E) {
        return 0;
    }
    // Everything, while the player plays a slot machine (the casino reads the real function).
    if victory_menu::knobs::CASINO_BLOCK_ALL.load(Ordering::Relaxed) {
        return 0;
    }
    // The casino's spin key, while the player is at a slot machine.
    let casino = victory_menu::knobs::CASINO_KEY_HIDE.load(Ordering::Relaxed);
    if casino != 0 && vk == i32::from(casino) {
        return 0;
    }
    let real: unsafe extern "system" fn(i32) -> i16 =
        std::mem::transmute(REAL_GAKS.load(Ordering::Relaxed));
    real(vk)
}

/// `XInputGetState`, with the pad's A and B buttons and its d-pad hidden
/// while the menu is open — they are the menu's own; every other input
/// (sticks, triggers, the rest) still reaches the game. The menu reads
/// the real function through `poll`'s own pointer.
#[inline(never)]
unsafe extern "system" fn xinput_detour(index: u32, state: *mut XINPUT_STATE) -> u32 {
    let real: unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32 =
        std::mem::transmute(REAL_XINPUT.load(Ordering::Relaxed));
    let result = real(index, state);
    if result == 0 && victory_menu::is_open() && !state.is_null() {
        // XINPUT_GAMEPAD_A | B | DPAD_UP | DPAD_DOWN | DPAD_LEFT | DPAD_RIGHT.
        (*state).Gamepad.wButtons &= !0x300F;
    }
    // Everything, while the player plays a slot machine: a pad at rest.
    if result == 0 && !state.is_null() && victory_menu::knobs::CASINO_BLOCK_ALL.load(Ordering::Relaxed) {
        let packet = (*state).dwPacketNumber;
        *state = std::mem::zeroed();
        (*state).dwPacketNumber = packet;
        return result;
    }
    // The casino's spin button, while the player is at a slot machine.
    let casino = victory_menu::knobs::CASINO_PAD_HIDE.load(Ordering::Relaxed);
    if result == 0 && casino != 0 && !state.is_null() {
        (*state).Gamepad.wButtons &= !casino;
    }
    result
}

/// Points every import named `name` in every loaded module of this process
/// at `detour`. Answers how many slots were patched.
unsafe fn patch_imports(name: &str, detour: usize) -> usize {
    let pid = GetCurrentProcessId();
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid);
    if snap == INVALID_HANDLE_VALUE {
        return 0;
    }
    let mut entry: MODULEENTRY32W = std::mem::zeroed();
    entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
    let mut patched = 0usize;
    if Module32FirstW(snap, &mut entry) != 0 {
        loop {
            let base = entry.modBaseAddr as usize;
            if base != 0 {
                patched += patch_module(base, name, detour);
            }
            if Module32NextW(snap, &mut entry) == 0 {
                break;
            }
        }
    }
    windows_sys::Win32::Foundation::CloseHandle(snap);
    patched
}

/// The import slots named `name` of the module at `base`.
unsafe fn patch_module(base: usize, name: &str, detour: usize) -> usize {
    let Some((desc, _size)) = import_directory(base) else {
        return 0;
    };
    let mut patched = 0;
    let mut at = desc;
    loop {
        // IMAGE_IMPORT_DESCRIPTOR, 20 bytes.
        let original_first = (at as *const u32).read_unaligned();
        let dll_name = (at as *const u32).add(3).read_unaligned();
        let first_thunk = (at as *const u32).add(4).read_unaligned();
        if original_first == 0 && dll_name == 0 && first_thunk == 0 {
            break;
        }
        let names = if original_first != 0 {
            original_first as usize
        } else {
            first_thunk as usize
        };
        let mut i = 0usize;
        loop {
            let thunk = (base + names).wrapping_add(i * 8) as *const u64;
            let entry = thunk.read_unaligned();
            if entry == 0 {
                break;
            }
            // Ordinal imports have the high bit set; ours are by name.
            if entry & (1 << 63) == 0
                && import_name_is(base, entry as u32, name.as_bytes())
            {
                let slot = (base + first_thunk as usize).wrapping_add(i * 8);
                let mut old: PAGE_PROTECTION_FLAGS = 0;
                if VirtualProtect(slot as *mut _, 8, PAGE_EXECUTE_READWRITE, &mut old) != 0 {
                    (slot as *mut usize).write_unaligned(detour);
                    VirtualProtect(slot as *mut _, 8, old, &mut old);
                    patched += 1;
                }
            }
            i += 1;
        }
        at += 20;
    }
    patched
}

/// The import directory (descriptors) of the module at `base`.
unsafe fn import_directory(base: usize) -> Option<(usize, usize)> {
    let lfanew = (base as *const u8).add(0x3C).cast::<u32>().read_unaligned() as usize;
    let nt = base + lfanew;
    // IMAGE_NT_HEADERS64: Signature(4) + FileHeader(20) = OptionalHeader at +24.
    let magic = (nt as *const u16).add(12).read_unaligned();
    if magic != 0x20B {
        return None;
    }
    // OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT=1]: the
    // directories start 112 bytes into the optional header.
    let entry = nt + 24 + 112 + 8;
    let rva = (entry as *const u32).read_unaligned() as usize;
    let size = (entry as *const u32).add(1).read_unaligned() as usize;
    (rva != 0).then_some((base + rva, size))
}

/// Whether the imported function at `rva` is named `name` (an
/// `IMAGE_IMPORT_BY_NAME`: a hint, then the name's bytes).
unsafe fn import_name_is(base: usize, rva: u32, name: &[u8]) -> bool {
    let bytes = (base + rva as usize + 2) as *const u8;
    for (i, &want) in name.iter().enumerate() {
        // SAFETY: forwarded from this function's contract; the import
        // name is NUL-terminated inside the image.
        if unsafe { bytes.add(i).read_unaligned() } != want {
            return false;
        }
    }
    // SAFETY: as above; the byte after the name is its NUL.
    unsafe { bytes.add(name.len()).read_unaligned() == 0 }
}

/// `text` as a null-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

