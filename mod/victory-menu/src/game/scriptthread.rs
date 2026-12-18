//! Running small jobs inside the title's own script threads, where the
//! natives that need "the running script" (cameras, object creation) answer.
//!
//! Credit (required by its licence): a trimmed port of CptnMath's script
//! thread hook from CptnTrainer (`scriptthread.rs` and the script program /
//! task walks in `actions.rs`, AGPL-3.0 with mandatory attribution —
//! "CptnMath — CptnTrainer", https://github.com/CptnMathh/CptnTrainer),
//! itself crediting worldsmith by worldsmithh (GPL-3.0-or-later) and
//! Kerosene (ACDevkit, MIT) for the TLS slot scan. The trampoline, the
//! prologue check, the code store and the walks are theirs; the vehguard is
//! left out (it is off on the translation layers anyway).
//!
//! The hook goes on the handler of PLAYER_PED_ID, which every script of the
//! title calls every frame: a jump to a trampoline that saves the caller's
//! registers, runs the queued jobs, replays the stolen prologue and jumps back.

use super::mem;
use super::natives::Natives;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const GET_ID_OF_THIS_THREAD: u64 = 0x9410_969F_AAAD_A3CB;
/// The handler's first eight bytes on 1.0.2.1 (CptnMath's): `push rsi; push rdi;
/// push rbx; sub rsp, 30h` and the next opcode's first byte.
const EXPECT: u64 = u64::from_le_bytes([0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83]);
const PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30];
const IMAGE_SIZE: usize = 0x0B06_D000;

/// Which script thread a job wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Want {
    /// The one kept from job to job (cameras belong to the script that made them).
    Home,
    /// Any script whose program holds this type's record (object creation is answered only there).
    OwnsType(u64),
    /// This thread id.
    Thread(u32),
}

type Job = (Want, Box<dyn FnOnce(&Ctx) + Send>, std::time::Instant);
static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
static OPEN: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static NATIVES: OnceLock<Natives> = OnceLock::new();
/// The script thread Home jobs run on (its id + 1; 0: none yet).
static HOME: AtomicU64 = AtomicU64::new(0);

/// What a job sees: the title's natives, callable in the script thread.
pub(crate) struct Ctx {
    base: usize,
    pub(crate) thread: u32,
    /// The title's script block of this thread.
    pub(crate) block: usize,
}

impl Ctx {
    pub(crate) fn base(&self) -> usize {
        self.base
    }

    pub(crate) fn native(&self, hash: u64, args: &[u64]) -> Option<[u64; 4]> {
        let rva = NATIVES.get()?.find(hash)?;
        // SAFETY: a scanned handler of the title, called on a title script thread.
        Some(unsafe { super::actions::call_native(self.base + rva as usize, args) })
    }
}

/// Queues `job` for the kept script thread.
#[allow(dead_code)]
pub(crate) fn post(job: impl FnOnce(&Ctx) + Send + 'static) {
    post_to(Want::Home, job);
}

/// Queues `job` for the script thread `want` names (dropped after 5 s unrun).
pub(crate) fn post_to(want: Want, job: impl FnOnce(&Ctx) + Send + 'static) {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).push((want, Box::new(job), std::time::Instant::now()));
}

/// Whether the hook is live.
pub(crate) fn open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

extern "win64" fn on_tick() {
    // A panic must never unwind into the title's script frames.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if OPEN.load(Ordering::SeqCst) && BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(tick));
            BUSY.store(false, Ordering::SeqCst);
        }
    }));
}

fn tick() {
    let mut q = match JOBS.try_lock() {
        Ok(q) => q,
        Err(_) => return,
    };
    if q.is_empty() {
        return;
    }
    // Only inside a running script: the title finds "the running script" in its
    // TLS block at +0x1478 (1.0.2.1, 0x144f61f00). PLAYER_PED_ID is also called
    // from the title's own code, where there is none (run casino9 crashed there).
    let Some((block, _)) = script_context() else { return };
    let base = BASE.load(Ordering::SeqCst);
    let mut ctx = Ctx { base, thread: 0, block };
    let id = ctx.native(GET_ID_OF_THIS_THREAD, &[]).map_or(u32::MAX, |r| r[0] as u32);
    if id == 0 || id == u32::MAX {
        return;
    }
    ctx.thread = id;
    let here = u64::from(id) + 1;
    let now = std::time::Instant::now();
    let home = HOME.load(Ordering::Relaxed);
    let oldest_home = q.iter().filter(|j| j.0 == Want::Home).map(|j| j.2).min();
    // Home jobs stay with the kept thread; another script takes over only when it has left them for 1 s.
    let take_home = home == here || oldest_home.is_some_and(|t| home == 0 || now.duration_since(t).as_millis() >= 1000);
    let mut owns: Option<bool> = None;
    let all = std::mem::take(&mut *q);
    let mut mine = Vec::new();
    for job in all {
        let wanted = match job.0 {
            Want::Home => take_home,
            Want::Thread(t) => t == id,
            Want::OwnsType(hash) => *owns.get_or_insert_with(|| owns_type(&ctx, hash)),
        };
        if wanted {
            mine.push(job);
        } else if now.duration_since(job.2).as_secs() < 5 {
            q.push(job);
        }
    }
    drop(q);
    if mine.iter().any(|j| j.0 == Want::Home) && home != here {
        HOME.store(here, Ordering::Relaxed);
        super::actions::log(&format!("scriptthread: camera jobs run on script thread {id}"));
    }
    for (_, job, _) in mine {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&ctx))).is_err() {
            super::actions::log("scriptthread: a job panicked; dropped");
        }
    }
}

/// The calling thread's script block and context (none: no script runs on it):
/// CptnMath's/Kerosene's scan of the thread's 128 TLS slots for the title's
/// block, whose +0x1478 holds the context (an object with a vtable inside the
/// title's image). Under the translation layers the title's slot is not 0.
fn script_context() -> Option<(usize, usize)> {
    let t: u64;
    // SAFETY: the thread's own TLS array pointer (gs:[0x58] on x64 Windows).
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) t) };
    if t == 0 {
        return None;
    }
    let base = BASE.load(Ordering::SeqCst);
    (0..128usize).find_map(|i| {
        let b = mem::read_u64(t as usize + 8 * i).filter(|&b| b != 0)? as usize;
        let ctx = mem::read_u64(b + 0x1478).filter(|&c| c != 0)? as usize;
        let vt = mem::read_u64(ctx)? as usize;
        (vt >= base && vt < base + IMAGE_SIZE).then_some((b, ctx))
    })
}

/// CptnMath's script program: the context's vtable entry 4 answers it
/// (called only when that entry points inside the title's image).
pub(crate) fn script_program(block: usize) -> Option<usize> {
    let ctx = mem::read_u64(block + 0x1478).filter(|&c| c != 0)? as usize;
    let vt = mem::read_u64(ctx)? as usize;
    let f = mem::read_u64(vt + 0x20)? as usize;
    let base = BASE.load(Ordering::SeqCst);
    if base == 0 || f < base || f >= base + IMAGE_SIZE {
        return None;
    }
    // SAFETY: the title's own accessor of the context, called with it.
    let p = unsafe { std::mem::transmute::<usize, unsafe extern "win64" fn(usize) -> usize>(f)(ctx) };
    (p != 0).then_some(p)
}

/// CptnMath's type walk: the program's type ranges, records 136 bytes wide,
/// the type hash at +0x10; answers the registration's index (the token).
pub(crate) fn type_token(prog: usize, hash: u64) -> Option<u32> {
    let tab = mem::read_u64(prog + 0x148)? as usize;
    let count = mem::read_u32(prog + 0x144)?.min(64);
    for i in 0..count as usize {
        let (Some(m), Some(first), Some(end)) = (
            mem::read_u64(tab + i * 24).map(|v| v as usize),
            mem::read_u32(tab + i * 24 + 16),
            mem::read_u32(tab + i * 24 + 20),
        ) else {
            continue;
        };
        let Some(recs) = mem::read_u64(m + 0x30).map(|v| v as usize) else { continue };
        for k in first..end.min(first.saturating_add(4096)) {
            let rec = recs + (k - first) as usize * 136;
            if mem::read_u64(rec + 0x10) == Some(hash) {
                return Some(k);
            }
        }
    }
    None
}

fn owns_type(ctx: &Ctx, hash: u64) -> bool {
    script_program(ctx.block).and_then(|p| type_token(p, hash)).is_some()
}

/// CptnMath's handle resolution: the object table behind the script context.
pub(crate) fn resolve_task(block: usize, handle: u32) -> Option<usize> {
    let ctx = mem::read_u64(block + 0x1470).filter(|&c| c != 0)? as usize;
    let slots = mem::read_u64(ctx + 0x1610)? as usize;
    let stride = mem::read_u32(ctx + 0x161c)? as usize;
    if slots == 0 || stride == 0 {
        return None;
    }
    let at = mem::read_u64(slots + usize::try_from((handle >> 4) & 0xff_ffff).ok()? * stride).unwrap_or(0);
    let at = (at & 0x00ff_ffff_ffff_ffff) as usize;
    (at != 0).then_some(at)
}

/// CptnMath's trampoline: volatile GPRs and xmm0-5 saved, `on_tick` called,
/// all restored, the stolen prologue replayed, a jump back.
fn trampoline(back: usize) -> Vec<u8> {
    let mut c = vec![0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    c.extend([0x48, 0x83, 0xec, 0x60]);
    for n in 0..6u8 {
        c.extend([0xf3, 0x0f, 0x7f, 0x44 | (n << 3), 0x24, n * 0x10]);
    }
    c.extend([0x48, 0x83, 0xec, 0x20]);
    c.extend([0x48, 0xb8]);
    c.extend((on_tick as extern "win64" fn() as usize as u64).to_le_bytes());
    c.extend([0xff, 0xd0]);
    c.extend([0x48, 0x83, 0xc4, 0x20]);
    for n in 0..6u8 {
        c.extend([0xf3, 0x0f, 0x6f, 0x44 | (n << 3), 0x24, n * 0x10]);
    }
    c.extend([0x48, 0x83, 0xc4, 0x60]);
    c.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    c.extend(PROLOGUE);
    c.extend([0xff, 0x25, 0, 0, 0, 0]);
    c.extend((back as u64).to_le_bytes());
    c
}

fn alloc_near(target: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    let start = target & !0xffff;
    for k in 1..16_000usize {
        let at = start.checked_sub(k * 0x1_0000)?;
        // SAFETY: plain allocation of one page.
        let p = unsafe { VirtualAlloc(at as *const _, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
        if !p.is_null() {
            return Some(p as usize);
        }
    }
    None
}

unsafe fn store_code(at: usize, value: u64) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: eight bytes of the title's code, verified by the caller.
    unsafe {
        if VirtualProtect(at as *const _, 8, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        (*(at as *const AtomicU64)).store(value, Ordering::SeqCst);
        VirtualProtect(at as *const _, 8, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 8);
    }
    true
}

/// Hooks the PLAYER_PED_ID handler; false (nothing touched) when its first
/// bytes are not the expected prologue.
///
/// # Safety
/// `base` is the title's mapped image; called once.
pub(crate) unsafe fn install(base: usize, natives: Natives) -> bool {
    let Some(rva) = natives.find(PLAYER_PED_ID) else {
        super::actions::log("scriptthread: PLAYER_PED_ID not among the scanned natives");
        return false;
    };
    let site = base + rva as usize;
    if mem::read_u64(site) != Some(EXPECT) {
        super::actions::log("scriptthread: the handler's first bytes are not the expected prologue; not hooking");
        return false;
    }
    let Some(t) = alloc_near(site) else {
        super::actions::log("scriptthread: no memory near the handler");
        return false;
    };
    let code = trampoline(site + 7);
    // SAFETY: a fresh committed page; the trampoline is far smaller.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), t as *mut u8, code.len()) };
    let Ok(rel) = i32::try_from(t as i64 - (site as i64 + 5)) else {
        return false;
    };
    let mut b = EXPECT.to_le_bytes();
    b[0] = 0xe9;
    b[1..5].copy_from_slice(&rel.to_le_bytes());
    b[5] = 0x90;
    b[6] = 0x90;
    BASE.store(base, Ordering::SeqCst);
    let _ = NATIVES.set(natives);
    OPEN.store(true, Ordering::SeqCst);
    // SAFETY: the bytes were just verified; the store is atomic.
    if unsafe { !store_code(site, u64::from_le_bytes(b)) } {
        OPEN.store(false, Ordering::SeqCst);
        super::actions::log("scriptthread: the patch would not write");
        return false;
    }
    super::actions::log(&format!("scriptthread: hooked at +{rva:#x}"));
    true
}
