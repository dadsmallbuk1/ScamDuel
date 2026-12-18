//! The game actions' driver, kept inside this crate so nothing outside the
//! trainer is touched: the title's executable is loaded by the emulator as
//! a real DLL named `*-image-*.dll`, so it is found by a snapshot of
//! this process's modules — no dependency on the loader, no handle.
//!
//! On a thread of its own it waits for that module to be mapped, finds the
//! title's cheat update and its natives by the patterns in [`sites`] and
//! [`natives`], hooks the update's call ([`sites::install`]) and hands the
//! rest to [`actions`]. On unless `VICTORY_GAME_ACTIONS=0`.

mod actions;
mod casino;
mod wallet;
mod scriptthread;
mod casino_world;
mod casino_sound;
mod casino_phone;
mod scamduel;
mod scamduel_fx;
mod scamduel_mines;
mod scamduel_roulette;
mod mem;
pub(super) mod money;
mod natives;
mod pattern;
mod pe;
mod sites;
#[cfg(windows)]
mod testcmd;

/// The local test hook's thread (`testcmd`).
#[cfg(windows)]
pub(crate) fn start_test_commands() {
    testcmd::start();
    casino::start();
    casino_phone::start();
}

/// The title module's base in this process, once the driver found it
/// (`*-image-*.dll`, the largest: the game's own executable).
static MODULE_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The title module's path on disk, once the driver found it: the
/// details panel reads its version resource for the build string.
#[cfg(windows)]
static MODULE_PATH: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);

/// The title build's file version ("V2026.12.01.21-34"), read once from
/// the image's version resource; `None` while the module is not mapped
/// or it has no version info.
#[cfg(windows)]
pub fn title_build() -> Option<String> {
    use std::sync::OnceLock;
    static BUILD: OnceLock<Option<String>> = OnceLock::new();
    let path = MODULE_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    BUILD.get_or_init(|| version_string(&path)).clone()
}

#[cfg(not(windows))]
pub fn title_build() -> Option<String> {
    None
}

/// `FileVersion` of the version resource of the file at `path`, through
/// version.dll (GetFileVersionInfo + VerQueryValue on the translation's
/// StringFileInfo block).
#[cfg(windows)]
fn version_string(path: &std::path::Path) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: plain Win32 version queries on a null-terminated path.
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut trans: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut tlen = 0u32;
        let query = |sub: &str| -> Option<String> {
            let sub: Vec<u16> = OsStr::new(sub)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(buf.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) == 0
                || ptr.is_null()
                || len < 2
            {
                return None;
            }
            let words = std::slice::from_raw_parts(ptr.cast::<u16>(), (len as usize) / 2);
            let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
            let text = String::from_utf16_lossy(&words[..end]);
            let text = text.trim_matches('\0').trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        let trans_name: Vec<u16> = "\\VarFileInfo\\Translation"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if VerQueryValueW(
            buf.as_ptr().cast(),
            trans_name.as_ptr(),
            &mut trans,
            &mut tlen,
        ) == 0
            || trans.is_null()
            || tlen < 4
        {
            return None;
        }
        let pair = std::slice::from_raw_parts(trans.cast::<u16>(), 2);
        let block = format!("\\StringFileInfo\\{:04x}{:04x}\\FileVersion", pair[0], pair[1]);
        query(&block).or_else(|| query("\\StringFileInfo\\040904b0\\FileVersion"))
    }
}

/// The title module's file name, once the driver found it: which port's
/// image this is (`darner-image-*.dll`, `victory-image-*.dll`…).
#[cfg(windows)]
pub(crate) fn module_name() -> Option<String> {
    MODULE_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
}

#[cfg(not(windows))]
pub(crate) fn module_name() -> Option<String> {
    None
}

/// The title module's base, or `None` before the driver found it.
pub(crate) fn module_base() -> Option<usize> {
    match MODULE_BASE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        base => Some(base),
    }
}

/// A line for the console and the actions' log file.
#[cfg(windows)]
pub(crate) fn log(line: &str) {
    actions::log_pub(line);
}

#[cfg(not(windows))]
pub(crate) fn log(_line: &str) {}

/// Holds every other thread of this process still while it lives: used for
/// the one write to the title's code, which must not be seen half changed.
/// A snapshot of the thread list, so a thread that starts meanwhile is not
/// held (it cannot be inside the title's update before the module exists
/// anyway).
#[cfg(windows)]
pub(crate) struct HeldThreads(Vec<u32>);

#[cfg(windows)]
impl Drop for HeldThreads {
    fn drop(&mut self) {
        resume_all(&self.0);
    }
}

#[cfg(windows)]
fn resume_all(ids: &[u32]) {
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    for &id in ids {
        // SAFETY: opens the thread of this process for resume only.
        let t = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, id) };
        if !t.is_null() {
            // SAFETY: resumes the suspended thread once.
            unsafe {
                ResumeThread(t);
                windows_sys::Win32::Foundation::CloseHandle(t);
            }
        }
    }
}

/// Suspends every thread but the caller's; the returned guard resumes them.
#[cfg(windows)]
pub(crate) fn hold_threads() -> HeldThreads {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, THREADENTRY32, TH32CS_SNAPTHREAD, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, SuspendThread, THREAD_SUSPEND_RESUME};
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }
    let me = unsafe { GetCurrentThreadId() };
    let mut ids = Vec::new();
    // SAFETY: a snapshot of this process's threads; the entry is ours.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap as isize != -1 {
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            if Thread32First(snap, &mut entry) != 0 {
                loop {
                    if entry.th32OwnerProcessID == GetCurrentProcessId() && entry.th32ThreadID != me {
                        // SAFETY: opens the thread for suspend only.
                        let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if !t.is_null() {
                            SuspendThread(t);
                            windows_sys::Win32::Foundation::CloseHandle(t);
                            ids.push(entry.th32ThreadID);
                        }
                    }
                    if Thread32Next(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            windows_sys::Win32::Foundation::CloseHandle(snap);
        }
    }
    HeldThreads(ids)
}

/// The base of the title's module in this process: the largest of the
/// `*-image-*.dll`s (the game's own executable; the others are its
/// libraries), from a Toolhelp module snapshot.
#[cfg(windows)]
fn find_module() -> Option<usize> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
        TH32CS_SNAPMODULE32,
    };
    // SAFETY: a snapshot of this process's modules.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, 0) };
    if snap as isize == -1 {
        return None;
    }
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
    let mut found = None;
    // SAFETY: filled by the snapshot calls.
    unsafe {
        if Module32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry.szModule.iter().position(|&c| c == 0).unwrap_or(entry.szModule.len());
                let name = String::from_utf16_lossy(&entry.szModule[..len])
                    .to_ascii_lowercase();
                // Any port's image: `*-image-*.dll`, `darner-image-*.dll`,
                // `foxhound-image-*.dll`… the game's executable is always the
                // largest of them.
                if name.contains("-image-")
                    && name.ends_with(".dll")
                    && found
                        .as_ref()
                        .is_none_or(|(_, size, _)| entry.modBaseSize as usize > *size)
                {
                    let plen = entry
                        .szExePath
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExePath.len());
                    found = Some((
                        entry.modBaseAddr as usize,
                        entry.modBaseSize as usize,
                        String::from_utf16_lossy(&entry.szExePath[..plen]),
                    ));
                }
                if Module32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
    }
    unsafe { CloseHandle(snap) };
    #[cfg(windows)]
    if let Some((_, _, path)) = &found {
        *MODULE_PATH.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(std::path::PathBuf::from(path));
    }
    found.map(|(base, _, _)| base)
}

/// The mapped title image, once it is there and parses as a PE32+.
#[cfg(windows)]
fn title_image() -> Option<(usize, pe::Image)> {
    let base = find_module()?;
    pe::parse(base).map(|info| (base, info))
}

/// Starts the game actions: a thread that waits for the title's module,
/// finds the places of [`sites`], hooks the cheat update and starts the
/// actions. Returns at once; everything after is logged to
/// `%TEMP%\victory-actions\log.txt`.
pub fn start() {
    if !sites::wanted() {
        return;
    }
    #[cfg(windows)]
    {
        let spawned = std::thread::Builder::new().name("victory-game-actions".into()).spawn(|| {
            // The module is mapped before the first frame; give the loader
            // a moment, then look for up to two minutes.
            for _ in 0..240 {
                if let Some((base, info)) = title_image() {
                    MODULE_BASE.store(base, std::sync::atomic::Ordering::Relaxed);
                    // SAFETY: `base` is the mapped image `info` was parsed
                    // from; `install` holds every other thread for its one
                    // patch to the title's code.
                    let (found, hooked) = unsafe {
                        sites::install(base, &info, actions::frame_hook as *const () as usize)
                    };
                    // SAFETY: the sites were found in this image and the
                    // hook is in (or `start` says why not); the natives'
                    // scan only reads the image.
                    unsafe { actions::start(base, &info, found, hooked) };
                    // The money scan is not started here: it runs only on
                    // demand, when the menu first asks about the money.
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            log("the title's module was not found");
        });
        if spawned.is_err() {
            log("the game actions' thread could not be started");
        }
    }
    #[cfg(not(windows))]
    let _ = ();
}
