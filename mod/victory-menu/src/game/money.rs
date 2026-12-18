//! The player's cash on hand and bank balance, found by where the values
//! live and kept reachable through the title's own objects.
//!
//! The two amounts sit as `u32`s side by side in a structure the title's
//! HUD binds to (`UiHudCashDataProvider`): cash first, bank four bytes
//! later. That structure is heap-allocated, so its address changes every
//! run; what does not change is its shape. The structure sits inside a
//! larger object that carries two pointers into the title's module at
//! fixed offsets (+0x80 and +0x98), and its first field points back to the
//! HUD provider object, which itself carries a module pointer at +0x20.
//! Those three module pointers are stable offsets of the 1.0.2.1 build,
//! so [`scan`] finds the structure by its signature in this process's own
//! memory — no pointer chain to maintain, and it works on every launch.
//!
//! The scan is heavy (it reads the process's writable memory), so it is
//! strictly on demand: it starts only when the menu first asks about the
//! money items, tries a few times at most, and gives up for good when they
//! fail — the items then show as unavailable. It can also be turned off
//! entirely with `VICTORY_MONEY_SCAN=0` for setups the scan does not suit.
//! Reads and writes are plain `u32`s — no call into the title is needed
//! for a number the game itself keeps as plain data.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use super::mem;

/// The money structure once found: where cash and bank are, plus the
/// provider pointer used to revalidate the find on every access (the
/// structure can be reallocated when the save changes).
#[derive(Clone, Copy)]
struct Money {
    /// Address of the provider pointer field; cash is at +8, bank at +12.
    base: usize,
    /// The provider object the structure points back to.
    provider: usize,
}

/// Where the search stands.
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Nothing asked yet, or between attempts.
    Idle,
    /// A scan thread is reading memory.
    Scanning,
    /// Found (the value is in `MONEY`) — revalidated on each access.
    Found,
    /// The attempts are spent: the item stays unavailable this run.
    Failed,
}

static MONEY: Mutex<Option<Money>> = Mutex::new(None);
static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);
/// How many scans this search session has run.
static TRIES: AtomicU32 = AtomicU32::new(0);

/// Module offsets (from the image base) of the pointers that identify the
/// money object, the 1.0.2.1 build.
const TYPE_A: usize = 0xABC_4750; // at object +0x80
const TYPE_B: usize = 0xABC_4288; // at object +0x98
const PROVIDER_TYPE: usize = 0xABC_3CB0; // at provider +0x20

/// How many scans one search session may run before giving up.
const MAX_TRIES: u32 = 3;

/// The base of the title's module in this process (`*-image-*.dll`,
/// the biggest one: the game's own executable).
fn module_base() -> Option<usize> {
    crate::game::module_base()
}

/// The `u64` a module pointer has for `rva` in this run.
fn module_ptr(rva: usize) -> Option<u64> {
    Some(module_base()? as u64 + rva as u64)
}

/// A heap pointer sanity check: userspace, above the null page, and not
/// inside the title's module (those are the module pointers we compare).
fn looks_heap(p: u64) -> bool {
    p >= 0x1_0000 && p < 0x8000_0000_0000
}

/// Verifies the object at `base` (the provider-pointer field of the money
/// structure) against the module pointers and returns the structure.
fn verify(base: usize) -> Option<Money> {
    let provider = mem::read_u64(base)? as usize;
    if !looks_heap(provider as u64) {
        return None;
    }
    // The provider carries the class marker at +0x20.
    if mem::read_u64(provider + 0x20)? != module_ptr(PROVIDER_TYPE)? {
        return None;
    }
    // The two module pointers at +0x80/+0x98 of the same object.
    if mem::read_u64(base + 0x80)? != module_ptr(TYPE_A)? {
        return None;
    }
    if mem::read_u64(base + 0x98)? != module_ptr(TYPE_B)? {
        return None;
    }
    // cash and bank are u32s right after the provider pointer; both must
    // be plausible amounts (positive, under a billion).
    let cash = mem::read_u32(base + 8)?;
    let bank = mem::read_u32(base + 12)?;
    if cash >= 1_000_000_000 || bank >= 1_000_000_000 {
        return None;
    }
    Some(Money { base, provider })
}

/// One committed, writable, readable region of this process's memory.
#[cfg(windows)]
fn regions() -> Vec<(usize, usize)> {
    use windows_sys::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE,
        PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE, PAGE_WRITECOPY, PAGE_EXECUTE_READWRITE,
        PAGE_EXECUTE_WRITECOPY,
    };
    unsafe extern "system" {
        fn GetCurrentProcess() -> windows_sys::Win32::Foundation::HANDLE;
    }
    let mut out = Vec::new();
    let mut addr = 0usize;
    // SAFETY: queries this process's own address space; `mbi` is ours.
    unsafe {
        loop {
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            if VirtualQueryEx(
                GetCurrentProcess(),
                addr as *const _,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            ) == 0
            {
                break;
            }
            let base = mbi.BaseAddress as usize;
            let size = mbi.RegionSize;
            if size == 0 {
                break;
            }
            let protect = mbi.Protect as u32;
            // Private heaps and writable mapped views: the money object was
            // seen in a private heap, but a mapped view costs little to
            // include and some builds place it there.
            let kind = mbi.Type == MEM_PRIVATE || mbi.Type == MEM_MAPPED;
            let readable = mbi.State == MEM_COMMIT
                && kind
                && protect
                    & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE
                        | PAGE_EXECUTE_WRITECOPY)
                    != 0
                && protect & (PAGE_GUARD | PAGE_NOACCESS) == 0;
            if readable {
                out.push((base, size));
            }
            addr = base.wrapping_add(size);
            if addr <= base {
                break;
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn regions() -> Vec<(usize, usize)> {
    Vec::new()
}

/// Scans this process's writable memory for the money object's signature.
/// Returns every verified candidate (usually one). Gentle on purpose: it
/// pauses briefly between chunks so the game keeps its share of the CPU.
fn scan() -> Vec<Money> {
    let Some(needle) = module_ptr(TYPE_A) else { return Vec::new() };
    let needle2 = module_ptr(TYPE_B);
    let needle_bytes = needle.to_le_bytes();
    let mut found = Vec::new();
    const CHUNK: usize = 4 << 20;
    const OVERLAP: usize = 16;
    /// Pause after this many bytes read, so one core is not saturated for
    /// the whole scan on setups that cannot spare it.
    const YIELD_EVERY: usize = 256 << 20;
    let mut buf = vec![0u8; CHUNK];
    let mut since_yield = 0usize;
    for (base, size) in regions() {
        let mut off = 0usize;
        while off < size {
            let want = (size - off).min(CHUNK);
            let at = base + off;
            // ReadProcessMemory on self; a region can unmap under us, in
            // which case the read simply comes back short and we move on.
            let mut got = 0usize;
            // SAFETY: `buf` is CHUNK bytes; `got` receives the count.
            let ok = unsafe {
                windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                    windows_sys::Win32::System::Threading::GetCurrentProcess(),
                    at as *const _,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    want,
                    &mut got,
                )
            };
            if ok == 0 || got < 8 {
                off += CHUNK;
                continue;
            }
            since_yield += got;
            if since_yield >= YIELD_EVERY {
                since_yield = 0;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let data = &buf[..got];
            for (i, w) in data.windows(8).enumerate() {
                if w != needle_bytes {
                    continue;
                }
                let hit = at + i;
                // The second module pointer sits 0x18 bytes later; the
                // provider's own class marker is checked in `verify`.
                if needle2.is_some_and(|v| mem::read_u64(hit + 0x18) == Some(v))
                    && hit >= 0x80
                    && (hit - 0x80) % 16 == 0
                {
                    // Object base is 0x80 before the first type pointer.
                    if let Some(m) = verify(hit - 0x80) {
                        if !found.iter().any(|f: &Money| f.base == m.base) {
                            found.push(m);
                        }
                    }
                }
            }
            if got < CHUNK {
                break;
            }
            off += CHUNK - OVERLAP;
        }
    }
    found
}

/// Whether the scan may run at all: the trainer's switch allows it and
/// `VICTORY_MONEY_SCAN=0` did not turn it off.
fn wanted() -> bool {
    crate::trainer_enabled()
        && std::env::var_os("VICTORY_MONEY_SCAN").is_none_or(|v| v != "0")
}

/// The scan thread: a few spaced attempts, then the phase settles on
/// `Found` or `Failed` for good.
fn worker() {
    // Give the game a moment to build the HUD bindings, then look; the
    // waits grow so a save still loading gets later chances.
    for attempt in 0..MAX_TRIES {
        let wait = [10u64, 30, 60][attempt as usize];
        std::thread::sleep(std::time::Duration::from_secs(wait));
        if module_base().is_none() {
            continue;
        }
        TRIES.fetch_add(1, Ordering::Relaxed);
        let found = scan();
        super::log(&format!(
            "money scan (try {}): {} candidate{}",
            attempt + 1,
            found.len(),
            if found.len() == 1 { "" } else { "s" }
        ));
        for m in &found {
            super::log(&format!("money at {:#x} (provider {:#x})", m.base, m.provider));
        }
        if let Some(m) = found.into_iter().next() {
            *MONEY.lock().unwrap() = Some(m);
            *PHASE.lock().unwrap() = Phase::Found;
            return;
        }
    }
    *PHASE.lock().unwrap() = Phase::Failed;
    super::log("money scan: gave up; the money items stay unavailable this run");
}

/// Makes sure a search is running when there is still reason to look:
/// starts the scan thread on the first ask, restarts it if a found
/// structure went stale (save reload), and never runs past `MAX_TRIES`
/// without success.
fn ensure() {
    if !wanted() {
        *PHASE.lock().unwrap() = Phase::Failed;
        return;
    }
    let mut phase = PHASE.lock().unwrap();
    match *phase {
        Phase::Found | Phase::Scanning | Phase::Failed => return,
        Phase::Idle => {}
    }
    if TRIES.load(Ordering::Relaxed) >= MAX_TRIES {
        *phase = Phase::Failed;
        return;
    }
    *phase = Phase::Scanning;
    drop(phase);
    let spawned = std::thread::Builder::new()
        .name("victory-money".into())
        .spawn(worker);
    if spawned.is_err() {
        *PHASE.lock().unwrap() = Phase::Failed;
    }
}

/// The money, revalidated against the provider's class marker so a stale
/// address (save reload, object freed) drops the find and searches again.
/// Any access starts the bounded search when nothing is held yet.
fn money() -> Option<Money> {
    let stored = *MONEY.lock().unwrap();
    let Some(m) = stored else {
        ensure();
        return None;
    };
    let ok = mem::read_u64(m.provider + 0x20)
        .is_some_and(|v| module_ptr(PROVIDER_TYPE) == Some(v));
    if ok {
        return Some(m);
    }
    *MONEY.lock().unwrap() = None;
    // It worked before, so it may work again: a fresh session of tries.
    TRIES.store(0, Ordering::Relaxed);
    *PHASE.lock().unwrap() = Phase::Idle;
    ensure();
    None
}

/// `Ok` when the amounts can be read and written now, else why not.
/// Asking here is what starts the (bounded, gentle) search.
pub fn ready() -> Result<(), String> {
    if money().is_some() {
        return Ok(());
    }
    ensure();
    match *PHASE.lock().unwrap() {
        Phase::Scanning | Phase::Idle | Phase::Found => {
            // `Found` without a live `Money` is a transient between the
            // find being stored and the next revalidation.
            Err("WIP: still looking for the player's money in this run.".to_owned())
        }
        Phase::Failed => Err(
            "WIP: the player's money could not be found in this run; giving up.".to_owned(),
        ),
    }
}

/// The cash on hand.
pub fn cash() -> Option<u32> {
    mem::read_u32(money()?.base + 8)
}

/// The bank balance.
pub fn bank() -> Option<u32> {
    mem::read_u32(money()?.base + 12)
}

/// Sets the cash on hand.
pub fn set_cash(value: u32) -> bool {
    money().is_some_and(|m| mem::write(m.base + 8, &value.to_le_bytes()))
}

/// Sets the bank balance.
pub fn set_bank(value: u32) -> bool {
    money().is_some_and(|m| mem::write(m.base + 12, &value.to_le_bytes()))
}

