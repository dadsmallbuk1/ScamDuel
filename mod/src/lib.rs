//! The trainer as a DLL: injected into the running title it starts the
//! `victory-menu` crate's threads (input, the cheat hook on the title's own
//! update, the painters) and puts the menu over the game in layered windows
//! of its own — no change to the emulator needed. `trainer.exe` (the bin of
//! this package) is what puts it there.
//!
//! Inside the title's process the menu's game driver finds the
//! `*-image-*.dll` the loader mapped and hooks its cheat update, so
//! every cheat runs on the title's own thread exactly as the integrated
//! build does. Wrong process: the driver simply never finds the module and
//! nothing happens.

// The Win32 surface is unsafe end to end; the unsafe blocks inside the
// unsafe fns would only repeat the signature.
#![allow(unsafe_op_in_unsafe_fn)]
#![allow(clippy::missing_safety_doc)]

mod hooks;
mod overlay;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::HINSTANCE;

/// What `DllMain` is told.
const DLL_PROCESS_ATTACH: u32 = 1;

/// The loader's entry: starts the trainer's thread and returns — everything
/// after runs there, out of the loader's lock.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    _instance: HINSTANCE,
    reason: u32,
    _reserved: *mut std::ffi::c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        let _ = std::thread::Builder::new()
            .name("victory-trainer".into())
            .spawn(|| {
                overlay::run();
            });
    }
    1
}
