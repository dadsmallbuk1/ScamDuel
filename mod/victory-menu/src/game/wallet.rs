//! The player's real pocket cash, through the title's own inventory code
//! (build 1.0.2.1), for the casino proof of concept.
//!
//! Credits (required by their licences): the payment call, the getters, the
//! HUD refresh and the inventory walk are the findings of CptnMath's
//! CptnTrainer (`wallet.rs`, AGPL-3.0 with attribution,
//! https://github.com/CptnMathh/CptnTrainer), ACDevkit's Kerosene
//! (`src/wallet.cpp`, MIT) and letilav0's VISE (MIT); the payment method is
//! worldsmith's (GPL-3.0-or-later). The walk's callback layout and the
//! cash item's quantity at +0x18 were checked against the title's own
//! balance reader (0x140b1ef00) and its callback (0x142ecb9f0) for this port.
//!
//! - Reading: the title's own getters (cash, bank, stash, total).
//! - Winning: the title's own payment call adds the money (a credit booked
//!   by the title, as Kerosene's and CptnTrainer's "give cash").
//! - Staking: the title has no debit call either mod found, so the stake is
//!   taken from the cash item itself (Kerosene's way of lowering the wallet):
//!   its quantity, found through the title's own inventory walk, never a
//!   memory scan; then the HUD is told the new totals.
//!
//! Nothing is called unless the image size and the first bytes of every
//! function used are exactly the ones recorded for 1.0.2.1. Everything runs
//! on the title's thread, from the trainer's deferred call.

use super::mem;

const IMAGE_SIZE: usize = 0x0B06_D000;

const CASH_GETTER: usize = 0x00B7_C9E0; // i64 ()
const BANK_GETTER: usize = 0x00B7_C910; // i64 ()
const STASH_GETTER: usize = 0x00B7_C990; // i64 ()
const TOTAL_GETTER: usize = 0x00B7_CA30; // i64 ()
const HUD: usize = 0x00B7_CA60; // void (i64 total, i64 cash, i64 stash, i64 bank)
const PED_ENTITY: usize = 0x0526_E340; // entity* (const 16-byte ped reference*)
const ENTITY_FROM_HANDLE: usize = 0x050A_B0D0; // inventory* (u32 handle)
const READY: usize = 0x0012_9270; // u32 (u32 id, u64 storage)
const PAY: usize = 0x011F_C930; // void (query, u32* tx, u32 item, i64 amount, u32 reason, const u8* flags)
const CURRENCY_DEF: usize = 0x0333_8D40; // void* (u32 bucket)
const FOR_EACH: usize = 0x02EB_7360; // void (inventory*, definition*, callback*)
const ITEM_LOOKUP: usize = 0x02EB_6CA0; // item* (items, u16 count, u32 type, u32 variant)
const COPY16: usize = 0x008D_04C0; // the callback's storage copier
const NOOP: usize = 0x0000_4380; // the callback's storage destructor (nothing to do)
/// Global: pointer to the local player's information; its +0x9C is the ped handle.
const INFO: usize = 0x0AB5_6E38;
/// Global u32: the transaction id meaning "none".
const NO_TRANSACTION: usize = 0x0AB3_CD80;

const HANDLE_OFF: usize = 0x9C;
const QUERY_OFF: usize = 0x198;
const QTY_OFF: usize = 0x18;
const PAY_REASON: u32 = 0xBC94_03C8;
const MONEY_ITEM: u32 = 0x7C40_7083;
/// The pocket bucket the cash getter reads.
const POCKET: u32 = 0x96F2_DE61;
/// The title caps pocket cash at this.
pub const CASH_CAP: i64 = 20_000;

const SIGS: [(usize, [u8; 12]); 14] = [
    (CASH_GETTER, [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x4D, 0xA4, 0xFD, 0x09, 0x48]),
    (BANK_GETTER, [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x1D, 0xA5, 0xFD, 0x09, 0x48]),
    (STASH_GETTER, [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x9D, 0xA4, 0xFD, 0x09, 0x48]),
    (TOTAL_GETTER, [0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0xFD, 0xA3, 0xFD, 0x09, 0x48]),
    (HUD, [0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x44, 0x24, 0x40, 0x4C, 0x8D, 0x5C]),
    (PED_ENTITY, [0x56, 0x48, 0x83, 0xEC, 0x20, 0xE8, 0x86, 0x8F, 0x1C, 0xFB, 0x48, 0x85]),
    (ENTITY_FROM_HANDLE, [0x48, 0x83, 0xEC, 0x28, 0xE8, 0x17, 0x00, 0x00, 0x00, 0x48, 0x85, 0xC0]),
    (READY, [0x48, 0x89, 0xD0, 0x48, 0x85, 0xD2, 0x74, 0x0A, 0x89, 0xCA, 0x48, 0x89]),
    (PAY, [0x4D, 0x85, 0xC9, 0x0F, 0x8F, 0xA7, 0x7E, 0xCC, 0x01, 0x8B, 0x05, 0x41]),
    (CURRENCY_DEF, [0x56, 0x48, 0x8B, 0x05, 0x58, 0xE8, 0x87, 0x07, 0x48, 0x85, 0xC0, 0x74]),
    (FOR_EACH, [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xF8, 0x00, 0x00, 0x00]),
    (ITEM_LOOKUP, [0x56, 0x57, 0x66, 0x85, 0xD2, 0x74, 0x6D, 0x0F, 0xB7, 0xD2, 0xC1, 0xE2]),
    (COPY16, [0x48, 0x85, 0xC9, 0x74, 0x08, 0xC5, 0xF8, 0x10, 0x02, 0xC5, 0xF8, 0x11]),
    (NOOP, [0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC]),
];

/// The balances as the title counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balances {
    pub cash: i64,
    pub bank: i64,
    pub stash: i64,
    pub total: i64,
}

pub struct Wallet {
    base: usize,
}

/// A pointer that can be an object of the title's heap.
fn plausible(p: usize) -> bool {
    (0x10000..0x8000_0000_0000).contains(&p) && p % 8 == 0
}

type Getter = unsafe extern "win64" fn() -> i64;

/// What the inventory walk hands our callback: where to put the cash items.
#[repr(C)]
struct Found {
    lookup: usize,
    count: usize,
    items: [usize; 8],
}

/// Where the running walk puts what it finds: the [`Found`] of the one walk
/// in progress (the title's thread makes one at a time), 0 outside a walk.
/// The callback's own inline storage is not used: the title hands the
/// callback a copy whose words did not come through (run casino3 crashed
/// reading them as null), so nothing of ours is kept there.
static FOUND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The callback the title's walk calls for each bucket record (the same
/// shape as the title's own at 0x142ecb9f0).
unsafe extern "win64" fn collect(_storage: *mut usize, record: *const u8, variant: u32) -> u32 {
    let at = FOUND.load(std::sync::atomic::Ordering::Relaxed);
    if at == 0 || record.is_null() || !plausible(record as usize) {
        return 1;
    }
    // SAFETY: called by the title's walk with its own record; `at` is the
    // walk's own Found, alive while FOUND holds it.
    unsafe {
        let found = &mut *(at as *mut Found);
        let (Some(items), Some(count)) = (mem::read_u64(record as usize + 8), mem::read_vec(record as usize + 0x10, 2)) else {
            return 1;
        };
        let items = items as usize;
        let count = u16::from_le_bytes([count[0], count[1]]);
        if count == 0 || !plausible(items) {
            return 1;
        }
        let lookup: unsafe extern "win64" fn(usize, u16, u32, u32) -> usize = std::mem::transmute(found.lookup);
        let item = lookup(items, count, MONEY_ITEM, variant);
        if item != 0 && found.count < found.items.len() {
            found.items[found.count] = item;
            found.count += 1;
        }
    }
    1
}

impl Wallet {
    /// The wallet of this image, if it is build 1.0.2.1 byte for byte where it matters.
    pub fn checked(base: usize, size: usize) -> Result<Wallet, String> {
        if size != IMAGE_SIZE {
            return Err(format!("not game build 1.0.2.1 (image size {size:#x})"));
        }
        for (rva, expected) in SIGS {
            if mem::read_vec(base + rva, expected.len()).is_none_or(|b| b != expected) {
                return Err(format!("the title's money code at {rva:#x} is not what 1.0.2.1 has"));
            }
        }
        Ok(Wallet { base })
    }

    fn get(&self, rva: usize) -> i64 {
        // SAFETY: signature-checked getters that take nothing (caller: title thread).
        unsafe { std::mem::transmute::<usize, Getter>(self.base + rva)() }
    }

    /// The balances, from the title's own getters.
    ///
    /// # Safety
    /// On the title's thread.
    pub unsafe fn balances(&self) -> Balances {
        Balances {
            cash: self.get(CASH_GETTER),
            bank: self.get(BANK_GETTER),
            stash: self.get(STASH_GETTER),
            total: self.get(TOTAL_GETTER),
        }
    }

    /// The local player's inventory, as the cash getter finds it.
    unsafe fn player_inventory(&self) -> Result<usize, String> {
        let info = mem::read_u64(self.base + INFO).ok_or("the player information is unreadable")? as usize;
        if !plausible(info) {
            return Err("no player in the world yet".into());
        }
        let handle = mem::read_u32(info + HANDLE_OFF).unwrap_or(0);
        if handle == 0 {
            return Err("no player in the world yet".into());
        }
        // SAFETY: signature-checked; the title's entity table lookup.
        let inv = unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(u32) -> usize>(self.base + ENTITY_FROM_HANDLE)(handle)
        };
        if !plausible(inv) {
            return Err("the player's inventory was not found".into());
        }
        let (Some(id), Some(storage)) = (mem::read_u32(inv + 0x0C), mem::read_u64(inv + 0x10)) else {
            return Err("the inventory could not be read".into());
        };
        // SAFETY: as above.
        let ready = unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(u32, u64) -> u32>(self.base + READY)(id, storage)
        };
        if ready == 0 {
            return Err("the inventory isn't ready".into());
        }
        Ok(inv)
    }

    /// The pocket's cash items (their addresses), through the title's own walk.
    unsafe fn pocket_items(&self, inv: usize) -> Result<Vec<usize>, String> {
        // SAFETY: signature-checked.
        let def = unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(u32) -> usize>(self.base + CURRENCY_DEF)(POCKET)
        };
        if def == 0 {
            return Err("the pocket's currency definition was not found".into());
        }
        let mut found = Found { lookup: self.base + ITEM_LOOKUP, count: 0, items: [0; 8] };
        // The callback as the title lays it out: inline storage at +0x10
        // (16-aligned), then invoke / copy / destroy at +0x50 / +0x58 / +0x60.
        #[repr(C, align(16))]
        struct Callback([usize; 14]);
        let mut cb = Callback([0; 14]);
        cb.0[2] = 0; // storage word 0 (the title's own keeps the item hash's address; ours is unused)
        cb.0[3] = 0;
        cb.0[10] = collect as unsafe extern "win64" fn(*mut usize, *const u8, u32) -> u32 as usize;
        cb.0[11] = self.base + COPY16;
        cb.0[12] = self.base + NOOP;
        FOUND.store(std::ptr::from_mut(&mut found) as usize, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: signature-checked; the callback and `found` are ours and outlive the call.
        unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(usize, usize, *mut Callback)>(self.base + FOR_EACH)(
                inv, def, &mut cb,
            );
        }
        FOUND.store(0, std::sync::atomic::Ordering::Relaxed);
        Ok(found.items[..found.count].to_vec())
    }

    /// Tells the HUD the current totals (Kerosene's refresh).
    unsafe fn refresh_hud(&self) {
        // SAFETY: title thread; signature-checked.
        let b = unsafe { self.balances() };
        unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(i64, i64, i64, i64)>(self.base + HUD)(
                b.total, b.cash, b.stash, b.bank,
            );
        }
    }

    /// Takes `stake` from the pocket cash. Answers the cash (before, after)
    /// as the title's getter reads it.
    ///
    /// # Safety
    /// On the title's thread.
    pub unsafe fn take(&self, stake: i64) -> Result<(i64, i64), String> {
        if stake <= 0 {
            return Err("the stake must be positive".into());
        }
        // SAFETY: forwarded.
        let before = unsafe { self.balances() }.cash;
        if before < stake {
            return Err(format!("Not enough cash: ${before}, the stake is ${stake}"));
        }
        let inv = unsafe { self.player_inventory() }?;
        let items = unsafe { self.pocket_items(inv) }?;
        let mut taken = false;
        for item in items {
            let Some(qty) = mem::read_u64(item + QTY_OFF).map(|q| q as i64) else { continue };
            if qty >= stake {
                if !mem::write(item + QTY_OFF, &(qty - stake).to_le_bytes()) {
                    return Err("the cash item could not be written".into());
                }
                taken = true;
                break;
            }
        }
        if !taken {
            return Err("no cash item holds the stake".into());
        }
        let after = unsafe { self.balances() }.cash;
        if after != before - stake {
            return Err(format!("the cash went {before} -> {after}, not down by {stake}"));
        }
        unsafe { self.refresh_hud() };
        Ok((before, after))
    }

    /// Pays `amount` into the pocket through the title's own payment call
    /// (the title books it on its own time: watch the getter rise). Answers
    /// what was filed (the pocket is capped at [`CASH_CAP`]).
    ///
    /// # Safety
    /// On the title's thread; `ped` is PLAYER_PED_ID's reference of this frame.
    pub unsafe fn pay(&self, ped: [u64; 2], amount: i64) -> Result<i64, String> {
        let cash = unsafe { self.balances() }.cash;
        let amount = amount.min(CASH_CAP - cash);
        if amount < 1 {
            return Err(format!("the pocket is full (the game caps it at ${CASH_CAP})"));
        }
        #[repr(C, align(16))]
        struct Ref([u64; 2]);
        let reference = Ref(ped);
        // SAFETY: signature-checked routines; every answer checked before use.
        unsafe {
            let entity = std::mem::transmute::<usize, unsafe extern "win64" fn(*const u64) -> usize>(self.base + PED_ENTITY)(
                reference.0.as_ptr(),
            );
            let handle = if plausible(entity) { mem::read_u32(entity + HANDLE_OFF).unwrap_or(0) } else { 0 };
            if handle == 0 {
                return Err("the player has no wallet of its own".into());
            }
            let inv = std::mem::transmute::<usize, unsafe extern "win64" fn(u32) -> usize>(self.base + ENTITY_FROM_HANDLE)(handle);
            if !plausible(inv) {
                return Err("the player has no wallet of its own".into());
            }
            let (Some(id), Some(storage), Some(query)) =
                (mem::read_u32(inv + 0x0C), mem::read_u64(inv + 0x10), mem::read_u64(inv + QUERY_OFF))
            else {
                return Err("the inventory could not be read".into());
            };
            if !plausible(query as usize) || mem::read_u64(query as usize).is_none() {
                return Err("the inventory isn't ready".into());
            }
            if std::mem::transmute::<usize, unsafe extern "win64" fn(u32, u64) -> u32>(self.base + READY)(id, storage) == 0 {
                return Err("the inventory isn't ready".into());
            }
            let none = mem::read_u32(self.base + NO_TRANSACTION).ok_or("the transaction sentinel is unreadable")?;
            let mut tx = none;
            let flags: u8 = 0;
            std::mem::transmute::<usize, unsafe extern "win64" fn(u64, *mut u32, u32, i64, u32, *const u8)>(self.base + PAY)(
                query,
                &mut tx,
                MONEY_ITEM,
                amount,
                PAY_REASON,
                &flags,
            );
            if tx == none {
                return Err("the game didn't take the payment".into());
            }
        }
        Ok(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_the_game_file() {
        // The game's own file (read only, `SCAMDUEL_GAME_EXE`), mapped by sections; skipped without it.
        let Ok(path) = std::env::var("SCAMDUEL_GAME_EXE") else { return };
        let Ok(file) = std::fs::read(path) else { return };
        let pe = u32::from_le_bytes(file[0x3c..0x40].try_into().unwrap()) as usize;
        let sections = u16::from_le_bytes(file[pe + 6..pe + 8].try_into().unwrap()) as usize;
        let opt = u16::from_le_bytes(file[pe + 20..pe + 22].try_into().unwrap()) as usize;
        let image = u32::from_le_bytes(file[pe + 24 + 56..pe + 24 + 60].try_into().unwrap()) as usize;
        assert_eq!(image, IMAGE_SIZE);
        let read = |rva: usize| -> Vec<u8> {
            for i in 0..sections {
                let s = pe + 24 + opt + 40 * i;
                let u = |o: usize| u32::from_le_bytes(file[s + o..s + o + 4].try_into().unwrap()) as usize;
                let (vs, va, rs, rp) = (u(8), u(12), u(16), u(20));
                if (va..va + vs.max(rs)).contains(&rva) {
                    return file[rp + rva - va..rp + rva - va + 12].to_vec();
                }
            }
            Vec::new()
        };
        for (rva, expected) in SIGS {
            assert_eq!(read(rva), expected, "{rva:#x}");
        }
    }
}
