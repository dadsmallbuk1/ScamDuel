//! The trainer menu's game actions, done by the title's own code on the
//! title's own thread. Ported from mandy's `apps/leonida/src/game_actions.rs`
//! (`docs/mod-menu.md`, "Game actions" there).
//!
//! The title has a cheat system of its own, and the functions its cheats
//! call take plain arguments: a ped and a wanted level, an hour, a weather
//! type. [`sites`] finds them by the patterns of their code and turns the
//! title's once-a-frame call of its cheat input function into a call of
//! [`frame_hook`]. The menu (another thread) only queues a [`Request`]; the
//! hook hands the title's deferred-call queue (the one its own cheats go
//! through) a function of ours, and that function does what was asked where
//! the title would run a cheat. Nothing of the title is called from a
//! thread of ours.
//!
//! - `VICTORY_GAME_ACTIONS=0` turns it off (on by default).
//! - `VICTORY_GAME_ACTIONS_RUN="<s>:<command>;..."` asks for commands that
//!   many seconds after the start, for a test without the keyboard: `info`,
//!   `cheat <n>`, `wanted <n>`, `time <h> [m [s]]`, `hours <+-n>`,
//!   `pause <0|1>`, `weather <n|name|free>`, `nudge <dx> <dy> <dz> [frames]`,
//!   `spawn <model name|0x key>` (a vehicle of any model the title has,
//!   made by the spawn its vehicle cheats call), `god <0|1>` (the player
//!   invincible, through the title's natives found by their handlers:
//!   [`natives`]), `teleport <x> <y> <z>` (the title's own teleport,
//!   SET_ENTITY_COORDS, in the world's coordinates; the menu's Teleport page
//!   goes there too), `lift <metres>` (that far above the player's place in
//!   the world), and `native <0x hash> [slots]` (any native, its results
//!   into the log: the arguments are the asker's).
//! - `VICTORY_GAME_ACTIONS_WARP=1` lets a teleport write the ped's position
//!   on the title's thread: an experiment, the title's own function for
//!   moving a ped was not found.
//!
//! What is done is logged to `CptnTrainer.log` in the trainer's
//! folder (`%LOCALAPPDATA%\victory\CptnTrainer\`).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::mem;
use super::money;
use super::natives::{self, Natives};
use super::pe::Image;
use super::sites::{self as places, Site, Sites};
use crate::model::Value;

/// The title's deferred call takes four words: what the function is given,
/// the function, how its argument is copied into the queue and how the copy
/// is dropped (the pattern of `Site::Defer` fills them in that order).
#[repr(C)]
struct Closure {
    data: *mut u32,
    call: unsafe extern "win64" fn(*mut u32),
    copy: unsafe extern "win64" fn(*mut u32, *const u32),
    drop: unsafe extern "win64" fn(*mut u32),
}

/// What the menu (or the test script) asks the title's thread to do.
#[derive(Clone, Debug, PartialEq)]
enum Request {
    /// One of the title's own cheats, by its number in the title's table.
    Cheat(u32),
    /// The player's wanted level; 0 clears it.
    Wanted(i32),
    /// The time of day.
    Time { hour: i32, minute: i32, second: i32 },
    /// The hour, the minute kept.
    Hour(i32),
    /// So many hours on (or back).
    Hours(i32),
    /// The clock stopped or running.
    ClockPaused(bool),
    /// The weather type with this index, kept until [`Request::WeatherFree`].
    Weather(u32),
    /// The weather forced to what it is now.
    WeatherFreeze,
    WeatherFree,
    /// The ped's position written for so many frames
    /// (`VICTORY_GAME_ACTIONS_WARP=1`). Relative: added to where the ped is
    /// when the request is taken.
    Warp { to: [f32; 3], relative: bool, frames: u32 },
    /// A vehicle of this model key ([`model_key`]) made by the title's
    /// vehicle spawn, as its vehicle cheats make theirs (ahead of the
    /// player; the vehicle the spawn made before goes, as with the cheats).
    Spawn(u64),
    /// The player's ped invincible or not: SET_ENTITY_INVINCIBLE on
    /// PLAYER_PED_ID's reference ([`natives`]).
    God(bool),
    /// The player's ped set at a place by the title's own teleport:
    /// SET_ENTITY_COORDS on PLAYER_PED_ID's reference.
    Teleport { to: [f32; 3] },
    /// The player set at the map's active waypoint
    /// (IS_WAYPOINT_ACTIVE, then GET_ACTIVE_WAYPOINT_COORDS, then
    /// [`Request::Teleport`]).
    Waypoint,
    /// The player's ped set so many metres above (or below) its place in
    /// the world (GET_ENTITY_COORDS, then [`Request::Teleport`]).
    Lift(f32),
    /// The player's vehicle stripped of what the title's spawn gave it:
    /// doors unlocked, wanted-level influence off, its blip and the ped's
    /// cop marker gone (the menu's "Remove tracer" and the spawn clean-up).
    VehicleClean,
    /// A native by its hash with these argument slots, its first four result
    /// slots into the log (for tests: the arguments are the caller's to get
    /// right).
    Native { hash: u64, args: Vec<u64> },
    /// A native of the menu's flags ([`FLAGS`]) on the ped, the player's
    /// index, the player's vehicle or nothing, `args` after the target's
    /// own slots.
    Flag { id: &'static str },
    /// A native by its hash on the ped, the player's index, the player's
    /// vehicle or nothing, `args` after the target's own slots (the menu's
    /// one-shot actions: repair, clean…).
    NativeOn { target: NativeTarget, hash: u64, args: Vec<u64> },
    /// The animpostfx stacks' strengths zeroed once (the "no vignette"
    /// experiment); `work` repeats it while the toggle is on.
    Vignette,
    /// Every entity in a radius around the player cleared (the menu's
    /// "Clear area").
    ClearArea,
    /// The map's fog of war revealed on a grid around the player.
    RevealMap,
    /// What the runtime sees of the title, into the log.
    Info,
    /// The casino's money ([`super::wallet`]): op 0 reads the balances,
    /// 1 takes `amount` from the pocket cash, 2 pays `amount` in. The answer
    /// goes to [`CASINO_REPLY`] under `ticket`.
    CasinoMoney { op: u8, amount: i64, ticket: u64 },
}


/// The game's clock hour (0..23), if it can be read (for the casino's daily limit).
pub fn game_hour() -> Option<i32> {
    GAME.get()?.clock().map(|c| c.0)
}

/// The casino's money answers: (ticket, result of (cash before, cash after or filed amount, bank)).
static CASINO_REPLY: Mutex<Option<(u64, Result<(i64, i64, i64), String>)>> = Mutex::new(None);
static CASINO_TICKET: AtomicU64 = AtomicU64::new(0);

/// Asks the title's thread for a casino money operation and waits for the
/// answer (at most `wait`): op 0 balances (cash, cash, bank), 1 take
/// (before, after, bank), 2 pay (before, filed, bank).
pub fn casino_money(op: u8, amount: i64, wait: std::time::Duration) -> Result<(i64, i64, i64), String> {
    if !crate::trainer_enabled() {
        return Err("the trainer is off".into());
    }
    GAME.get().ok_or("the game isn't found yet")?;
    // One call at a time: the answer has a single slot (the cabinet, the phone and its payer all call this).
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let ticket = CASINO_TICKET.fetch_add(1, Ordering::Relaxed) + 1;
    ask(Request::CasinoMoney { op, amount, ticket });
    let until = std::time::Instant::now() + wait;
    while std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(15));
        let mut reply = CASINO_REPLY.lock().unwrap_or_else(|e| e.into_inner());
        if reply.as_ref().is_some_and(|r| r.0 == ticket) {
            return reply.take().unwrap().1;
        }
    }
    Err("the game did not answer in time".into())
}

/// What a [`Request::NativeOn`] or a flag's call is made on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NativeTarget {
    /// PLAYER_PED_ID's reference (two slots).
    Ped,
    /// PLAYER_ID's index (one slot).
    #[allow(dead_code)]
    Player,
    /// GET_PLAYERS_LAST_VEHICLE's reference (two slots).
    Vehicle,
    /// No target: the native takes only `args`.
    Global,
}

/// The title's functions, each at the address its pattern gave.
struct Game {
    base: usize,
    size: usize,
    sites: Sites,
    cheats_update: unsafe extern "win64" fn(),
    defer: unsafe extern "win64" fn(u32, *const Closure),
    /// The title's natives by hash ([`natives::scan`]).
    natives: Natives,
}

static GAME: OnceLock<Game> = OnceLock::new();
static QUEUE: Mutex<VecDeque<Request>> = Mutex::new(VecDeque::new());
/// Times the hook ran (the title's update steps), and times our deferred
/// work ran: inside the hook's own call, and later, at the queue's point of
/// rest.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static RAN_AT_ONCE: AtomicU64 = AtomicU64::new(0);
static RAN_LATER: AtomicU64 = AtomicU64::new(0);
static IN_HOOK: AtomicBool = AtomicBool::new(false);
/// The threads the hook and the work last ran on.
static HOOK_THREAD: AtomicU64 = AtomicU64::new(0);
static WORK_THREAD: AtomicU64 = AtomicU64::new(0);
/// A panic in our work: nothing more is done in the title.
static BROKEN: AtomicBool = AtomicBool::new(false);
/// The wanted level last seen (-1: not yet), and whether the menu wants it
/// read again.
static WANTED: AtomicI32 = AtomicI32::new(-1);
static SAMPLE: AtomicBool = AtomicBool::new(false);
static NEVER_WANTED: AtomicBool = AtomicBool::new(false);
/// God mode as last asked, and the update it was last given to the title
/// at: kept up (a ped made anew, after a death or a switch of character, is
/// not invincible).
static GOD: AtomicBool = AtomicBool::new(false);
static GOD_AT: AtomicU64 = AtomicU64::new(0);
/// The menu's native toggles that are on ([`FLAGS`]): kept up on the
/// title's thread while on, so a ped or vehicle made anew gets them again.
static FLAGS_ON: Mutex<std::collections::BTreeSet<&'static str>> =
    Mutex::new(std::collections::BTreeSet::new());
/// Whether any flag is on: lets [`work_waits`] skip the upkeep check.
static FLAGS_ANY: AtomicBool = AtomicBool::new(false);
static FLAGS_AT: AtomicU64 = AtomicU64::new(0);
/// No traffic: the title's "this frame" density natives are given a zero
/// multiplier on every update while on (they forget it otherwise).
static NO_TRAFFIC: AtomicBool = AtomicBool::new(false);
/// Infinite fuel and nitro: the tank's fraction, its floor and the nitro
/// level are set back to full on the title's thread while on (the
/// consumption scale alone did not hold).
static FUEL_KEEP: AtomicBool = AtomicBool::new(false);
/// The money the title last reported for the player (-1: not read yet),
/// and whether the menu wants it read at the next update.
static MONEY: AtomicI64 = AtomicI64::new(-1);
static MONEY_SAMPLE: AtomicBool = AtomicBool::new(false);
/// The last vehicle cheat number the menu asked for (the spawn picker's
/// shown value).
static SPAWN_CHEAT: AtomicI64 = AtomicI64::new(-1);
/// Whether the "no vignette" sweep runs on the title's thread.
static VIGNETTE_OFF: AtomicBool = AtomicBool::new(false);
/// "Everyone loves you" as the menu shows it; the pairs themselves are
/// set on the title's thread ([`Request::Love`]).
/// Flags that crashed the game on this build: greyed as WIP, not run.
const CRASHED: &[&str] = &["player.noiseless", "weapons.explosive", "player.wip_regen"];
/// Whether the natives that give the player's place in the world were
/// found; that place, and the update it was read at (on the title's thread,
/// every [`WORLD_EVERY`] updates: the menu's thread may not call a native).
static WORLD_ON: AtomicBool = AtomicBool::new(false);
/// The local test hook (`testcmd`) keeps the place fresh with the menu closed.
pub(crate) static TEST_WORLD: AtomicBool = AtomicBool::new(false);
static WORLD: Mutex<Option<[f32; 3]>> = Mutex::new(None);
static WORLD_AT: AtomicU64 = AtomicU64::new(0);
const WORLD_EVERY: u64 = 15;
static CLOCK_SYNC: AtomicBool = AtomicBool::new(false);
/// The clock held at a time of day while the pause is wanted: `work`
/// writes it back through the title's own setter on every pass, so the
/// time loops on that hour (PAUSE_CLOCK itself crashes this build).
static CLOCK_FREEZE: Mutex<Option<(i32, i32, i32)>> = Mutex::new(None);
/// The frames the spawned vehicles' clean-up is due on (the tracker and
/// lock strip, about three seconds on; several can be pending at once).
static SPAWN_CLEAN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// The ground snaps of spawned vehicles: (the frame each is due on, the
/// tries left, the vehicle's last seen z — 0.0 until seen). The spawn's
/// own call takes no place, so the vehicle the title drops is found
/// again (the closest one): landed already (its z holds still) it is
/// left alone; still falling, the ground's Z is asked once the spot's
/// collision has streamed in and a sane answer sets it down.
static SPAWN_SETTLE: Mutex<Vec<(u64, u8)>> = Mutex::new(Vec::new());
/// The position a warp holds, and for how many more frames.
static WARP: Mutex<Option<([f32; 3], u32)>> = Mutex::new(None);
/// The update at which a teleport to z = 0 is set back on the ground
/// (the spot files give no height; 0 means none pending), and how many
/// tries are left of it (the ground takes a moment to stream in).
static SNAP_AT: AtomicU64 = AtomicU64::new(0);
static SNAP_LEFT: AtomicU32 = AtomicU32::new(0);
/// The (x, y) a pending ground snap is for: the snap re-asks the ground
/// query there once the spot's collision has streamed in.
static SNAP_XY: Mutex<Option<(f32, f32)>> = Mutex::new(None);
/// A drop asked for whose model is still streaming in: the candidate
/// models' keys, its place (two slots), the frame it was asked on and
/// the stage (0 = the request is due, 1 = waiting for a model, done
/// after the object is made or the wait runs out).
/// The deferred call copies four bytes of this; what they are does not
/// matter.
static TICKET: AtomicU64 = AtomicU64::new(0);

/// Jenkins one-at-a-time of the lower-cased name: the title's hash of
/// names (its weather types').
pub fn joaat(name: &str) -> u32 {
    let mut h = 0u32;
    for c in name.to_ascii_lowercase().bytes() {
        h = h.wrapping_add(u32::from(c));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// A model's key in the title: the low 64 bits of MurmurHash3_x64_128
/// (seed 0) of its ASCII-lower-cased name. The title's vehicle cheats hand
/// their models' keys so (one of them is a model name's key of this hash,
/// checked against the 1.0.2.1 executable); the form is
/// kylepelham/El1xr's finding (`modmenu/names.rs`, GPL-3.0). The hash is
/// Austin Appleby's public-domain algorithm, written here from its
/// definition ([`murmur3_x64_128_low`]).
pub fn model_key(name: &str) -> u64 {
    murmur3_x64_128_low(&name.to_ascii_lowercase().into_bytes())
}

/// The first 64 bits (h1) of MurmurHash3_x64_128 of `data` with seed 0.
fn murmur3_x64_128_low(data: &[u8]) -> u64 {
    const C1: u64 = 0x87c3_7b91_1142_53d5;
    const C2: u64 = 0x4cf5_ad43_2745_937f;
    fn fmix(mut k: u64) -> u64 {
        k ^= k >> 33;
        k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
        k ^= k >> 33;
        k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        k ^ (k >> 33)
    }
    let mix1 = |k: u64| k.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
    let mix2 = |k: u64| k.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
    let (mut h1, mut h2) = (0u64, 0u64);
    let blocks = data.chunks_exact(16);
    let tail = blocks.remainder();
    for block in blocks {
        let k1 = u64::from_le_bytes(block[..8].try_into().unwrap());
        let k2 = u64::from_le_bytes(block[8..].try_into().unwrap());
        h1 ^= mix1(k1);
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52dc_e729);
        h2 ^= mix2(k2);
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }
    let word = |bytes: &[u8]| bytes.iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b));
    if tail.len() > 8 {
        h2 ^= mix2(word(&tail[8..]));
    }
    if !tail.is_empty() {
        h1 ^= mix1(word(&tail[..tail.len().min(8)]));
    }
    h1 ^= data.len() as u64;
    h2 ^= data.len() as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix(h1);
    h2 = fmix(h2);
    h1.wrapping_add(h2)
}

/// Natives by their hash in modpapi/scripthook-vi's native database (CC BY
/// 4.0, build 1.0.2.1). PLAYER_PED_ID takes nothing and gives the player's
/// ped as a script reference of two slots; SET_ENTITY_INVINCIBLE takes an
/// entity's reference (two slots) and on or off.
const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
/// SET_ENTITY_COORDS: an entity's reference (two slots), a place as four
/// packed floats (two slots), three axis flags, a flag to clear the area,
/// and a float; the database has it go to the title's teleport.
/// CLEAR_PLAYER_WANTED_LEVEL: a ped's reference (two slots); it resets the
/// ped's wanted state.
const SET_ENTITY_COORDS: u64 = 0xF9F5_FD94_F97B_C258;
const CLEAR_PLAYER_WANTED_LEVEL: u64 = 0x6D73_8559_B1B4_6693;
/// GET_ENTITY_COORDS: an entity's reference (two slots) and a flag; its
/// place in the world as four floats (two slots). The title keeps an
/// entity's place at +0x70 relative to an origin of its own, which this
/// native turns into the world's coordinates SET_ENTITY_COORDS takes.
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;

/// Natives of the menu's extra items, by their hashes in modpapi/
/// scripthook-vi's native database (build 1.0.2.1, CC BY 4.0). Each was
/// checked against the database's parameter list; whether the title's own
/// behaviour matches the studio's name for it is what playing tells.
const PLAYER_ID: u64 = 0xBE0F_39BF_DF49_C015;
const GET_PLAYERS_LAST_VEHICLE: u64 = 0xF4F4_E615_D069_188D;
const SET_ENTITY_VISIBLE: u64 = 0x37B2_7ED0_E86B_4B03;
const SET_PED_CAN_RAGDOLL: u64 = 0xA95A_B1D5_4ED7_C88F;
const SET_STAMINA_DEPLETION_MULTIPLIER: u64 = 0x7A27_6DB4_10A5_C2DD;
const SET_PED_INFINITE_AMMO_ALL_WEAPONS: u64 = 0xB974_9640_0434_A90C;
const SET_PED_INFINITE_AMMO_CLIP: u64 = 0x4943_58BE_0455_E1F9;
const SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER: u64 = 0xEE48_4EF5_2895_1B79;
const SET_PED_ARMOUR: u64 = 0x3447_39AA_F8F2_9535;
const SET_PED_MONEY: u64 = 0x797B_3E4A_5637_69F1;
const SET_PED_DRUNKNESS: u64 = 0xA4FB_052C_BF93_30AA;
const SET_PLAYER_SPECIAL_ABILITY_METER: u64 = 0x74C5_D2DA_F356_C98E;
/// The traffic densities are "this frame" natives: they must be called
/// every update while No traffic is on (see [`NO_TRAFFIC`]).
const SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x03D8_4ECC_9F9C_8B14;
const SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x6F1E_15F3_E06E_2BBB;
const SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0xC729_E2B5_0120_5E89;
const TURN_PLAYER_RADIO_OFF: u64 = 0xCCF4_C8D9_84F9_8D22;
const TURN_PLAYER_RADIO_ON: u64 = 0x5F75_7FE3_CEA9_DC72;
const SET_VEHICLE_FIXED: u64 = 0x562E_51A9_867E_ED7D;
const SET_VEHICLE_DIRT_LEVEL: u64 = 0x116E_A2F5_8A73_CB9F;
const PLACE_ENTITY_ON_GROUND_PROPERLY: u64 = 0x6188_D2D6_6A78_6EC4;
const SET_VEHICLE_DAMAGE_ENABLED: u64 = 0x09BC_1070_B32D_8BD9;
/// SET_VEHICLE_ENGINE_CAN_DEGRADE: the engine's life may fall or not.
const SET_VEHICLE_ENGINE_CAN_DEGRADE: u64 = 0x58E3_D977_B71B_3EC8;
/// _SET_VEHICLE_PARTS_DAMAGE_ENABLED: the vehicle's parts may be damaged
/// or not.
const SET_VEHICLE_PARTS_DAMAGE_ENABLED: u64 = 0x5F3B_5E8B_3A87_F93A;
/// SET_DISABLE_VEHICLE_PETROL_TANK_DAMAGE: the fuel tank's damage.
const SET_DISABLE_VEHICLE_PETROL_TANK_DAMAGE: u64 = 0x5DFF_E3EB_A86A_0418;
/// SET_VEHICLE_ENGINE_HEALTH: the engine's life, a float.
const SET_VEHICLE_ENGINE_HEALTH: u64 = 0x74B9_AB10_7423_A466;
/// SET_VEHICLE_BODY_HEALTH: the body's life, a float.
const SET_VEHICLE_BODY_HEALTH: u64 = 0x0D73_985F_AA33_551B;
/// SET_VEHICLE_PETROL_TANK_HEALTH: the tank's life, a float.
const SET_VEHICLE_PETROL_TANK_HEALTH: u64 = 0x1C41_36B3_954D_6E71;
const SET_CUSTOM_VEHICLE_SPEED_MULTIPLIERS: u64 = 0x1B9C_1D15_8B72_0C17;
const GET_PED_MONEY: u64 = 0x4578_4518_C096_EBA4;
const SET_WANTED_LEVEL_FOR_PED: u64 = 0x88C9_7E5E_37D8_2C5F;
const SET_MIN_FUEL_LEVEL: u64 = 0x6B5A_E56C_DDA2_D72A;
const SET_PETROL_LEVEL_FRACTION: u64 = 0x27AF_2B2C_B362_AC7B;
const SET_NITROUS_LEVEL: u64 = 0xF860_8BD9_6BB7_A1E7;
const SET_PED_GRAVITY: u64 = 0x4952_69F5_600B_B849;
const SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE: u64 = 0xE4B8_83B7_859A_CA96;
const REFILL_AMMO_IN_CURRENT_PED_WEAPON: u64 = 0x543F_AA0B_F5D5_4848;
const IS_WAYPOINT_ACTIVE: u64 = 0x3954_A11B_DFD4_E440;
const GET_ACTIVE_WAYPOINT_COORDS: u64 = 0x3C08_78C4_D64C_F2F8;
/// GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD: a place (two slots), a ground
/// Vector3 out and a normal Vector3 out; whether it answered. The spot
/// files give no height (z = 0): the ground under the spot is asked
/// for before the teleport.
const GET_GROUND_Z_AND_NORMAL: u64 = 0x9CE6_1954_D5D6_3565;
/// REQUEST_COLLISION_AT_COORD / LOAD_SCENE_START_SPHERE / LOAD_SCENE_STOP:
/// the spot's collision is asked for before the ground is, so the
/// ground query finds the terrain instead of the void under the map.
const REQUEST_COLLISION_AT_COORD: u64 = 0x9D5F_CC36_F5C8_DF0E;
const LOAD_SCENE_START_SPHERE: u64 = 0x40D0_E830_AEC0_755A;
const LOAD_SCENE_STOP: u64 = 0x63C1_863C_A574_FEE6;
/// SET_VEHICLE_IS_STOLEN: what marks a vehicle the title's systems
/// track; cleared, it reads as never stolen.
const SET_VEHICLE_IS_STOLEN: u64 = 0x200D_A365_93CD_037E;
/// SET_EVERYONE_IGNORE_PLAYER: the world stops reacting to the ped —
/// pedestrians cross the road, nobody flees or calls it in. The menu's
/// "Noiseless".
const SET_EVERYONE_IGNORE_PLAYER: u64 = 0x76DA_47AD_CB9C_F589;
/// _SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME: the wandering
/// pedestrians' spawn rate, per frame — 0 empties the streets.
const SET_AMBIENT_PED_DENSITY_MULTIPLIER: u64 = 0x1DF5_91DA_54F2_AAC0;
/// LAW::SUPPRESS_CRIME_THIS_FRAME: crimes are not reported this frame —
/// per frame, it is what keeps the law from ever dispatching.
const SUPPRESS_CRIME_THIS_FRAME: u64 = 0x2A82_8C76_87AE_881B;
/// The [WIP] natives, every hash read off gta6.gg's named tables.
const SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME: u64 = 0xD0E2_14F5_2A3E_6759;
const SET_PLAYER_HEALTH_RECHARGE_MULTIPLIER: u64 = 0x1430_8F21_7766_3DBB;
const MODIFY_VEHICLE_TOP_SPEED: u64 = 0x8B35_3295_CA52_6C73;
const SET_VEHICLE_FORWARD_SPEED: u64 = 0x60ED_0918_0606_D50B;
const SET_VEHICLE_TYRES_CAN_BURST: u64 = 0xCAEF_901A_142F_5B16;
/// MISC::CLEAR_AREA: the entities in a radius around a point gone.
const CLEAR_AREA: u64 = 0x1588_2A4E_C477_D569;
/// MAP::SET_MINIMAP_FOW_REVEAL_COORDINATE: the fog-of-war reveal —
/// "Reveal map" sweeps a grid of them.
const SET_MINIMAP_FOW_REVEAL_COORDINATE: u64 = 0xA991_3491_8CCB_7BFD;
/// MAP::_SET_MINIMAP_FOW_SHOULD_UPDATE: the fog's updates on or off,
/// with a style hash (0 for all).
const SET_MINIMAP_FOW_SHOULD_UPDATE: u64 = 0x0815_AC2C_9CD5_5EF4;
/// GET_CLOSEST_VEHICLE: a place (two slots), a radius, a model hash and
/// flags; the nearest vehicle's reference, whatever spawned it.
const GET_CLOSEST_VEHICLE: u64 = 0xC9BA_E7E4_AD0B_A2FC;
/// ENTITY::GET_ENTITY_FORWARD_VECTOR: the entity's way, a Vector3 —
/// where "in front of the player" is for the spawn settle.
const GET_ENTITY_FORWARD_VECTOR: u64 = 0xA44F_6468_DBED_263F;
/// GET_BLIP_FROM_ENTITY / REMOVE_BLIP / _REMOVE_COP_BLIP_FROM_PED: the
/// tracker strip's blip calls (a vehicle's map blip and the ped's cop
/// marker).
const GET_BLIP_FROM_ENTITY: u64 = 0x4292_902F_92D3_BE57;
const REMOVE_BLIP: u64 = 0xB855_5AB5_0D3C_3625;
const REMOVE_COP_BLIP_FROM_PED: u64 = 0x908F_D97A_BB8E_CB62;
/// _REMOVE_ENTITY_FROM_TRACKING_TRAILS / _UNTRACK_ENTITY_DAMAGE_EVENTS:
/// the vehicle's tracking trail and its damage events, when the title
/// keeps them (the Remove tracer item's guess at the GPS marker).
const REMOVE_ENTITY_FROM_TRACKING_TRAILS: u64 = 0x28C3_B21A_A7D9_1029;
const UNTRACK_ENTITY_DAMAGE_EVENTS: u64 = 0x6033_F30E_B681_2EBD;
/// SET_VEHICLE_DOORS_LOCKED (status 1 is the studio's "unlocked"), its
/// all-players and per-ped forms, and the wanted-level influence switch:
/// what a stripped vehicle gets.
const SET_VEHICLE_DOORS_LOCKED: u64 = 0xF8A2_AA26_6908_7595;
const SET_VEHICLE_DOORS_LOCKED_FOR_ALL_PLAYERS: u64 = 0x56B7_0723_DC7E_6882;
const SET_VEHICLE_DOORS_LOCKED_FOR_PED: u64 = 0x88EA_2F09_E464_074E;
const SET_VEHICLE_INFLUENCES_WANTED_LEVEL: u64 = 0x02AF_E25D_3E7B_D0BF;
/// The animpostfx stacks by index and a postfx's strength: the "no
/// vignette" toggle zeroes every stack's strength it finds (an
/// experiment — whether the title's vignette is one of them is what
/// playing tells).
const ANIMPOSTFX_GET_STACKHASH: u64 = 0x6E00_3264_7BD3_336B;
const SET_ANIMPOSTFX_STRENGTH: u64 = 0xA4D4_8DB9_354B_22D2;

/// One of the menu's toggles, as the natives that turn it on and off. A
/// float argument is the f32's bits in the slot's low half, as the title's
/// handlers read their slots.
struct Flag {
    /// The menu item's id.
    id: &'static str,
    /// What the calls are made on.
    target: NativeTarget,
    /// The native and its arguments (after the target's slots) while on.
    on: (u64, &'static [u64]),
    /// The same while off (another hash when the on-call has no inverse,
    /// as the radio's).
    off: (u64, &'static [u64]),
    /// Whether `work` gives it to the title again while on: a ped or
    /// vehicle made anew loses what was set on the old one.
    keep: bool,
}

const F1: u64 = 1.0f32.to_bits() as u64;
const F15: u64 = 1.5f32.to_bits() as u64;
const F0: u64 = 0.0f32.to_bits() as u64;
const F5: u64 = 5.0f32.to_bits() as u64;
const F10: u64 = 10.0f32.to_bits() as u64;
const F30: u64 = 30.0f32.to_bits() as u64;
const F1000: u64 = 1000.0f32.to_bits() as u64;

/// The menu's extra toggles. `player.fast_swim` and `player.fast_run` are
/// guesses at what the title's natives do with them: the move-rate
/// override for the swim, the scripted speed multiplier for the run.
static FLAGS: &[Flag] = &[
    Flag { id: "player.invisible", target: NativeTarget::Ped, on: (SET_ENTITY_VISIBLE, &[0]), off: (SET_ENTITY_VISIBLE, &[1]), keep: true },
    Flag { id: "player.no_ragdoll", target: NativeTarget::Ped, on: (SET_PED_CAN_RAGDOLL, &[0]), off: (SET_PED_CAN_RAGDOLL, &[1]), keep: true },
    Flag { id: "player.noiseless", target: NativeTarget::Ped, on: (SET_EVERYONE_IGNORE_PLAYER, &[1]), off: (SET_EVERYONE_IGNORE_PLAYER, &[0]), keep: true },
    Flag { id: "player.stamina", target: NativeTarget::Ped, on: (SET_STAMINA_DEPLETION_MULTIPLIER, &[F0]), off: (SET_STAMINA_DEPLETION_MULTIPLIER, &[F1]), keep: true },
    // Fast run and fast swim: the move blend ratio native blocked the
    // player's run and did not speed the swim up — greyed as WIP, not run.
    // Flag { id: "player.fast_run" / "player.fast_swim", ... } — disabled.
    Flag { id: "weapons.infinite_ammo", target: NativeTarget::Ped, on: (SET_PED_INFINITE_AMMO_ALL_WEAPONS, &[1]), off: (SET_PED_INFINITE_AMMO_ALL_WEAPONS, &[0]), keep: true },
    Flag { id: "weapons.no_reload", target: NativeTarget::Ped, on: (SET_PED_INFINITE_AMMO_CLIP, &[1]), off: (SET_PED_INFINITE_AMMO_CLIP, &[0]), keep: true },
    // The damage modifier native, not incendiary ammo: the menu's "fire"
    // hits harder while it is on.
    Flag { id: "weapons.fire", target: NativeTarget::Ped, on: (SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER, &[F5]), off: (SET_PED_TO_PLAYER_WEAPON_DAMAGE_MODIFIER, &[F1]), keep: true },
    // The title's own explosive-ammo cheat crashes on this build: greyed
    // as WIP (see CRASHED), not run.
    // Flag { id: "weapons.explosive", ... } — disabled.
    // The focus meter is topped up on every keep-up: the concentration
    // never empties.
    Flag { id: "player.focus", target: NativeTarget::Ped, on: (SET_PLAYER_SPECIAL_ABILITY_METER, &[0, F1]), off: (SET_PLAYER_SPECIAL_ABILITY_METER, &[0, F1]), keep: true },
    Flag { id: "vehicle.god", target: NativeTarget::Vehicle, on: (SET_VEHICLE_DAMAGE_ENABLED, &[0]), off: (SET_VEHICLE_DAMAGE_ENABLED, &[1]), keep: true },
    Flag { id: "vehicle.boost", target: NativeTarget::Vehicle, on: (SET_CUSTOM_VEHICLE_SPEED_MULTIPLIERS, &[F15, F15, F15]), off: (SET_CUSTOM_VEHICLE_SPEED_MULTIPLIERS, &[F1, F1, F1]), keep: true },
    // Fuel and nitro never burn: FUEL_KEEP tops the tank and the nitro up
    // on the title's thread (see `work`); the consumption scale alone did
    // not hold.
    Flag { id: "vehicle.seatbelt", target: NativeTarget::Ped, on: (SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE, &[0]), off: (SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE, &[1]), keep: true },
    Flag { id: "world.moon_gravity", target: NativeTarget::Ped, on: (SET_PED_GRAVITY, &[0]), off: (SET_PED_GRAVITY, &[1]), keep: true },
    // SUPPRESS_CRIME_THIS_FRAME's crime type: -1 asks the law to swallow
    // every report, so nothing ever dispatches. -2 matches nothing and
    // is the off call (suppression itself stops when the keep ends).
    Flag { id: "world.no_police", target: NativeTarget::Ped, on: (SUPPRESS_CRIME_THIS_FRAME, &[0xFFFF_FFFF, 0, 0, 0]), off: (SUPPRESS_CRIME_THIS_FRAME, &[0xFFFF_FFFE, 0, 0, 0]), keep: true },
    Flag { id: "world.no_peds", target: NativeTarget::Global, on: (SET_AMBIENT_PED_DENSITY_MULTIPLIER, &[F0]), off: (SET_AMBIENT_PED_DENSITY_MULTIPLIER, &[F1]), keep: true },
    Flag { id: "misc.radio_off", target: NativeTarget::Global, on: (TURN_PLAYER_RADIO_OFF, &[]), off: (TURN_PLAYER_RADIO_ON, &[]), keep: false },
    // The [WIP] toggles: natives verified on gta6.gg, kept up while on.
    // SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME takes no arguments — each call
    // scatters the crowd once, so the keep makes it a panic switch.
    Flag { id: "player.wip_panic", target: NativeTarget::Ped, on: (SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME, &[]), off: (SET_ALL_RANDOM_PEDS_FLEE_THIS_FRAME, &[]), keep: true },
    Flag { id: "player.wip_regen", target: NativeTarget::Player, on: (SET_PLAYER_HEALTH_RECHARGE_MULTIPLIER, &[F10]), off: (SET_PLAYER_HEALTH_RECHARGE_MULTIPLIER, &[F1]), keep: true },
    Flag { id: "vehicle.wip_tyres", target: NativeTarget::Vehicle, on: (SET_VEHICLE_TYRES_CAN_BURST, &[0]), off: (SET_VEHICLE_TYRES_CAN_BURST, &[1]), keep: true },
];

/// The menu's one-shot native actions (not kept up): repair, clean, flip.
const ONESHOTS: &[&str] = &[
    "vehicle.repair",
    "vehicle.clean",
    "vehicle.flip",
    "player.armour",
    "player.drunk",
    "weapons.max_ammo",
    "vehicle.wip_boost",
    "vehicle.wip_top_speed",
    "vehicle.wip_engine_repair",
];

/// The natives an item needs, all found in this executable: a flag's on
/// and off calls plus its target's, or a one-shot's.
fn natives_found(game: &Game, id: &str) -> Result<(), String> {
    let (target, mut needed) = if let Some(f) = flag(id) {
        (f.target, vec![f.on.0, f.off.0])
    } else {
        let (t, hash, _) = oneshot(id).ok_or_else(|| format!("{id}: not a native item"))?;
        (t, vec![hash])
    };
    needed.extend(match target {
        NativeTarget::Ped => vec![PLAYER_PED_ID],
        NativeTarget::Player => vec![PLAYER_ID],
        NativeTarget::Vehicle => vec![GET_PLAYERS_LAST_VEHICLE],
        NativeTarget::Global => vec![],
    });
    needed.iter().all(|&hash| game.natives.find(hash).is_some()).then_some(()).ok_or_else(|| {
        "Not in this executable: the title's natives for it were not found.".to_owned()
    })
}

/// A one-shot action's target, native and arguments (after the target's
/// slots).
fn oneshot(id: &str) -> Option<(NativeTarget, u64, &'static [u64])> {
    Some(match id {
        "vehicle.repair" => (NativeTarget::Vehicle, SET_VEHICLE_FIXED, &[]),
        "vehicle.clean" => (NativeTarget::Vehicle, SET_VEHICLE_DIRT_LEVEL, &[F0]),
        "vehicle.flip" => (NativeTarget::Vehicle, PLACE_ENTITY_ON_GROUND_PROPERLY, &[1]),
        "player.armour" => (NativeTarget::Ped, SET_PED_ARMOUR, &[100]),
        "player.drunk" => (NativeTarget::Ped, SET_PED_DRUNKNESS, &[1, F1]),
        "weapons.max_ammo" => (NativeTarget::Ped, REFILL_AMMO_IN_CURRENT_PED_WEAPON, &[]),
        "vehicle.wip_boost" => (NativeTarget::Vehicle, SET_VEHICLE_FORWARD_SPEED, &[F30, 0]),
        "vehicle.wip_top_speed" => (NativeTarget::Vehicle, MODIFY_VEHICLE_TOP_SPEED, &[F15]),
        "vehicle.wip_engine_repair" => (NativeTarget::Vehicle, SET_VEHICLE_ENGINE_HEALTH, &[F1000]),
        _ => return None,
    })
}

/// A flag by its menu id.
fn flag(id: &str) -> Option<&'static Flag> {
    FLAGS.iter().find(|f| f.id == id)
}

/// The most argument slots a native call passes.
const NATIVE_SLOTS: usize = 32;

/// A native's call context as its handler reads it ([`natives`]): the
/// argument slots, where the results go, and the argument count (a negative
/// one sends the handler down its error block); room after it for fields
/// some handlers may use. After kylepelham/El1xr's `modmenu/natives.rs`
/// (GPL-3.0).
#[repr(C)]
struct CallContext {
    args: *mut u64,
    ret: *mut u64,
    count: i32,
    rest: [u32; 23],
}

/// Argument or result slots, 16-byte aligned: a vector is four packed
/// floats in two slots, which a handler may move with aligned loads and
/// stores.
#[repr(C, align(16))]
struct Slots([u64; NATIVE_SLOTS]);

/// Calls the native handler at `entry` with `args` (at most
/// [`NATIVE_SLOTS`]); its first four result slots.
///
/// # Safety
/// `entry` is a native handler of the title ([`natives::scan`]), called on
/// a title thread with the arguments that native takes.
pub(crate) unsafe fn call_native(entry: usize, args: &[u64]) -> [u64; 4] {
    let mut slots = Slots([0; NATIVE_SLOTS]);
    let n = args.len().min(NATIVE_SLOTS);
    slots.0[..n].copy_from_slice(&args[..n]);
    let mut ret = Slots([0; NATIVE_SLOTS]);
    let mut context = CallContext { args: slots.0.as_mut_ptr(), ret: ret.0.as_mut_ptr(), count: n as i32, rest: [0; 23] };
    // SAFETY: the caller's contract: a handler, which takes one call context.
    let handler: unsafe extern "win64" fn(*mut CallContext) = unsafe { std::mem::transmute(entry) };
    // SAFETY: as above; the context and its slots live through the call.
    unsafe { handler(&mut context) };
    [ret.0[0], ret.0[1], ret.0[2], ret.0[3]]
}

/// Where a vehicle cheat's handler at `at` calls, if it is one: `sub rsp,
/// 28h; mov rcx, imm64` (the model's key), then `call rel32` (`code` from
/// `at` on, 19 bytes or more).
fn spawn_call_target(code: &[u8], at: usize) -> Option<usize> {
    let code = code.get(..19)?;
    if code[..6] != [0x48, 0x83, 0xEC, 0x28, 0x48, 0xB9] || code[14] != 0xE8 {
        return None;
    }
    let rel = i32::from_le_bytes(code[15..19].try_into().ok()?);
    (at + 19).checked_add_signed(rel as isize)
}

/// The names the menu's weather choices are looked up by in the title's
/// table of weather types (which holds the hashes of its types' names,
/// loaded from the title's data), in the order of the menu's list. Only
/// the ones the title is known to answer: SMOG and BROKEN named
/// nothing it has.
pub const WEATHER_NAMES: [&str; 5] = ["SUNNY", "CLOUDS", "OVERCAST", "RAIN", "THUNDER"];

/// The menu's vehicle items, in the order of the title's nine vehicle
/// cheats (7 to 15). Which vehicle each cheat holds is not known: the
/// labels are the menu's, the order is the table's.
const SPAWNS: [&str; 9] = [
    "spawn.sports",
    "spawn.super",
    "spawn.muscle",
    "spawn.suv",
    "spawn.offroad",
    "spawn.bike",
    "spawn.boat",
    "spawn.heli",
    "spawn.plane",
];
/// The title's cheat for health and armour, and the first of its vehicle
/// cheats.
const CHEAT_HEALTH: u32 = 2;
const CHEAT_VEHICLES: u32 = 7;
/// The cheat that spawns the Sanchez Cross motorcycle (found by trying
/// the table's numbers).
const CHEAT_SANCHES: u32 = 14;

/// Where an index is in a list of hashes.
fn index_of(hashes: &[u32], hash: u32) -> Option<usize> {
    hashes.iter().position(|h| *h == hash)
}

/// One command of `VICTORY_GAME_ACTIONS_RUN`. A weather name is given back
/// as text: only the running title has the table it is looked up in.
#[derive(Debug, PartialEq)]
enum Command {
    Do(Request),
    WeatherNamed(String),
}

fn parse_command(text: &str) -> Result<Command, String> {
    let mut words = text.split_whitespace();
    let name = words.next().ok_or("an empty command")?;
    let rest: Vec<&str> = words.collect();
    let int = |i: usize| -> Result<i32, String> {
        let word = rest.get(i).ok_or_else(|| format!("{name}: a number is missing"))?;
        word.parse::<i32>().map_err(|_| format!("{name}: {word} is not a number"))
    };
    let float = |i: usize| -> Result<f32, String> {
        let word = rest.get(i).ok_or_else(|| format!("{name}: a number is missing"))?;
        word.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("{name}: {word} is not a number"))
    };
    Ok(Command::Do(match name {
        "info" => Request::Info,
        "cheat" => Request::Cheat(u32::try_from(int(0)?).map_err(|_| "cheat: a number from 0 on")?),
        "wanted" => Request::Wanted(int(0)?),
        "time" => Request::Time {
            hour: int(0)?,
            minute: if rest.len() > 1 { int(1)? } else { 0 },
            second: if rest.len() > 2 { int(2)? } else { 0 },
        },
        "hours" => Request::Hours(int(0)?),
        "pause" => Request::ClockPaused(int(0)? != 0),
        "weather" => match rest.first().copied() {
            Some("free") => Request::WeatherFree,
            Some("freeze") => Request::WeatherFreeze,
            Some(word) => match word.parse::<u32>() {
                Ok(index) => Request::Weather(index),
                Err(_) => return Ok(Command::WeatherNamed(word.to_owned())),
            },
            None => return Err("weather: a type's number or name, or free".into()),
        },
        "nudge" => Request::Warp {
            to: [float(0)?, float(1)?, float(2)?],
            relative: true,
            frames: if rest.len() > 3 { int(3)?.clamp(1, 600) as u32 } else { 30 },
        },
        "spawn" => {
            let word = rest.first().ok_or("spawn: a model's name or 0x key")?;
            Request::Spawn(match word.strip_prefix("0x") {
                Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("spawn: {word} is not a key"))?,
                None => model_key(word),
            })
        }
        "god" => Request::God(int(0)? != 0),
        "teleport" => Request::Teleport { to: [float(0)?, float(1)?, float(2)?] },
        "lift" => Request::Lift(float(0)?),
        "native" => {
            let slot = |word: &str| -> Result<u64, String> {
                match word.strip_prefix("0x") {
                    Some(hex) => u64::from_str_radix(hex, 16).ok(),
                    None => word.parse::<i64>().ok().map(|v| v as u64),
                }
                .ok_or_else(|| format!("native: {word} is not a number"))
            };
            let hash = rest.first().ok_or("native: a hash (0x...) and its arguments")?;
            if !hash.starts_with("0x") {
                return Err(format!("native: {hash} is not a 0x hash"));
            }
            let args = rest[1..].iter().map(|w| slot(w)).collect::<Result<Vec<u64>, String>>()?;
            if args.len() > NATIVE_SLOTS {
                return Err(format!("native: at most {NATIVE_SLOTS} arguments"));
            }
            Request::Native { hash: slot(hash)?, args }
        }
        _ => return Err(format!("{name}: not a command")),
    }))
}

/// `VICTORY_GAME_ACTIONS_RUN`: `<seconds>:<command>` parts between `;`, in
/// the order given.
fn parse_script(text: &str) -> Result<Vec<(f32, Command)>, String> {
    text.split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (at, command) = part.split_once(':').ok_or_else(|| format!("{part}: expected <seconds>:<command>"))?;
            let at = at.trim().parse::<f32>().ok().filter(|s| s.is_finite() && *s >= 0.0);
            Ok((at.ok_or_else(|| format!("{part}: the seconds do not read"))?, parse_command(command)?))
        })
        .collect()
}

fn valid_time(hour: i32, minute: i32, second: i32) -> bool {
    (0..24).contains(&hour) && (0..60).contains(&minute) && (0..60).contains(&second)
}

/// The trainer's folder: `%LOCALAPPDATA%\victory\CptnTrainer\` — the
/// teleport spot files (`vp_*.txt`, `vice.txt`) live there.
fn out_dir() -> PathBuf {
    crate::settings::dir()
}

/// The trainer's log: `CptnTrainer.log` in its folder, where the DLL
/// reports too (the injector's own lines go to the same file).
fn log_file() -> PathBuf {
    crate::settings::log_file()
}

/// `HH:MM:SS.mmm` of the wall clock, for the log lines' timer.
fn stamp() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let s = t.as_secs();
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600 % 24,
        s / 60 % 60,
        s % 60,
        t.subsec_millis()
    )
}

/// A line for the console and the log file. `VICTORY_LOG=off` (the
/// launcher's "no log at all") or the menu's Logs toggle off silences both.
pub(crate) fn log(line: &str) {
    use std::io::Write as _;
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *OFF.get_or_init(|| std::env::var("VICTORY_LOG").is_ok_and(|v| v.eq_ignore_ascii_case("off")))
        || !crate::settings::logs_on()
    {
        return;
    }
    eprintln!("VIctory: game actions: {line}");
    let file = log_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(file, "{} {}", stamp(), line);
    }
}

/// For the driver's own lines (sites, start): same file and console.
pub(super) fn log_pub(line: &str) {
    log(line);
}

fn thread_id() -> u64 {
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // SAFETY: a call without arguments or conditions.
    u64::from(unsafe { GetCurrentThreadId() })
}

/// The PC's local hour, minute and second.
fn local_time() -> (i32, i32, i32) {
    unsafe extern "system" {
        fn GetLocalTime(time: *mut [u16; 8]);
    }
    let mut time = [0u16; 8];
    // SAFETY: fills the eight words of a SYSTEMTIME.
    unsafe { GetLocalTime(&mut time) };
    (i32::from(time[4]), i32::from(time[5]), i32::from(time[6]))
}

fn read_u32(address: usize) -> Option<u32> {
    mem::read_u32(address)
}

/// Three floats at `address`, when they are numbers of a place in a world.
fn read_vector(address: usize) -> Option<[f32; 3]> {
    let b = mem::read_vec(address, 12)?;
    let v: [f32; 3] = std::array::from_fn(|i| f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()));
    v.iter().all(|c| c.is_finite() && c.abs() < 1.0e6).then_some(v)
}

/// What the weather state holds.
struct Weather {
    hashes: Vec<u32>,
    prev: u32,
    next: u32,
    forced: u32,
}

const CHEAT_SITES: &[Site] = &[Site::CheatDispatch, Site::CheatTable, Site::PlayerPed];
const WANTED_SITES: &[Site] = &[Site::WantedSet, Site::WantedGet, Site::WantedLevelAt, Site::PlayerPed];
const CLOCK_SITES: &[Site] = &[Site::ClockSet, Site::ClockTime];
const PAUSE_SITES: &[Site] = &[Site::ClockPaused];
const WEATHER_SITES: &[Site] = &[
    Site::WeatherForce,
    Site::WeatherClear,
    Site::Weather,
    Site::WeatherPrev,
    Site::WeatherNext,
    Site::WeatherForced,
    Site::WeatherTypes,
];

impl Game {
    /// The site's address in this run.
    fn at(&self, site: Site) -> Option<usize> {
        self.sites.get(site).map(|rva| self.base + rva)
    }

    /// The player's ped, when there is one.
    fn ped(&self) -> Option<usize> {
        let ped = mem::read_u64(self.at(Site::PlayerPed)?)? as usize;
        (ped > 0x10000).then_some(ped)
    }

    fn position(&self) -> Option<[f32; 3]> {
        read_vector(self.ped()? + places::ENTITY_POSITION_AT)
    }

    fn forward(&self) -> Option<[f32; 3]> {
        read_vector(self.ped()? + places::ENTITY_FORWARD_AT)
    }

    /// Hour, minute, second.
    fn clock(&self) -> Option<(i32, i32, i32)> {
        let b = mem::read_vec(self.at(Site::ClockTime)?, 12)?;
        let n = |i: usize| i32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        valid_time(n(0), n(1), n(2)).then(|| (n(0), n(1), n(2)))
    }

    fn weather(&self) -> Option<Weather> {
        let count = read_u32(self.at(Site::Weather)?)? as usize;
        let types = mem::read_u64(self.at(Site::WeatherTypes)?)? as usize;
        // A table that is not loaded yet, or is not one.
        if count == 0 || count > 256 || types < 0x10000 {
            return None;
        }
        let hashes = (0..count)
            .map(|i| read_u32(types + i * places::WEATHER_TYPE_STRIDE))
            .collect::<Option<Vec<u32>>>()?;
        Some(Weather {
            hashes,
            prev: read_u32(self.at(Site::WeatherPrev)?)?,
            next: read_u32(self.at(Site::WeatherNext)?)?,
            forced: read_u32(self.at(Site::WeatherForced)?)?,
        })
    }

    /// Whether what `sites` name was found and the title's update runs.
    fn ready(&self, sites: &[Site], needs_player: bool) -> Result<(), String> {
        if BROKEN.load(Ordering::Relaxed) {
            return Err("Stopped: the trainer's own work in the title failed once (see the log).".into());
        }
        if !self.sites.has(sites) {
            return Err("Not in this executable: the title's code for it was not found (another build).".into());
        }
        if FRAMES.load(Ordering::Relaxed) == 0 {
            return Err("Not yet: the title's update has not run (still loading).".into());
        }
        if needs_player && self.ped().is_none() {
            return Err("Not yet: there is no player in the world.".into());
        }
        Ok(())
    }

    /// The wanted level of the ped at `ped`.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn wanted_level(&self, ped: usize) -> Option<i32> {
        let get: unsafe extern "win64" fn(u32) -> usize =
            // SAFETY: the address of the title's function, found by its pattern.
            unsafe { std::mem::transmute(self.at(Site::WantedGet)?) };
        let id = read_u32(ped + places::ENTITY_ID_AT)?;
        // SAFETY: the title's own lookup, called as the title's wanted-level function calls it.
        let state = unsafe { get(id) };
        if state < 0x10000 {
            return None;
        }
        read_u32(state + self.sites.get(Site::WantedLevelAt)?).map(|level| level as i32)
    }

    /// Does one request.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn perform(&self, request: &Request, frame: u64) -> Result<String, String> {
        let missing = "the title's code for it was not found";
        if let Request::CasinoMoney { op, amount, ticket } = *request {
            // SAFETY: on the title's thread, from the deferred call.
            let result = super::wallet::Wallet::checked(self.base, self.size).and_then(|w| unsafe {
                let b = w.balances();
                match op {
                    0 => Ok((b.cash, b.cash, b.bank)),
                    1 => w.take(amount).map(|(x, y)| (x, y, b.bank)),
                    _ => {
                        let me = self.native(PLAYER_PED_ID, &[])?;
                        if me[0] == 0 {
                            return Err("no player reference".into());
                        }
                        w.pay([me[0], me[1]], amount).map(|filed| (b.cash, filed, b.bank))
                    }
                }
            });
            let line = format!("casino money op {op} amount {amount}: {result:?}");
            *CASINO_REPLY.lock().unwrap_or_else(|e| e.into_inner()) = Some((ticket, result));
            return Ok(line);
        }
        match *request {
            Request::Cheat(number) => {
                if number >= places::CHEATS {
                    return Err(format!("cheat {number}: the title's table has {} cheats", places::CHEATS));
                }
                let (Some(dispatch), Some(table)) = (self.at(Site::CheatDispatch), self.at(Site::CheatTable)) else {
                    return Err(missing.into());
                };
                // The table's entry is a function of the title, or the table is not what it was taken for.
                let handler = mem::read_u64(table + number as usize * 8).unwrap_or(0) as usize;
                if !(self.base..self.base + self.size).contains(&handler) {
                    return Err(format!("cheat {number}: the table's entry is not code of the title"));
                }
                let dispatch: unsafe extern "win64" fn(*const u32) =
                    // SAFETY: the address of the title's dispatcher, found by its pattern.
                    unsafe { std::mem::transmute(dispatch) };
                // SAFETY: what the title does with a typed cheat: the dispatcher with the cheat's number.
                unsafe { dispatch(&number) };
                Ok(format!("cheat {number} run by the title"))
            }
            Request::Wanted(level) => {
                let level = level.clamp(0, 6);
                let ped = self.ped().ok_or("no player")?;
                let Some(set) = self.at(Site::WantedSet) else { return Err(missing.into()) };
                // SAFETY: forwarded from this function's contract.
                let now = unsafe { self.wanted_level(ped) }.ok_or("the player has no wanted state")?;
                if now == level {
                    return Ok(format!("wanted level already {level}"));
                }
                let set: unsafe extern "win64" fn(usize, i32, u32, u32, u32) =
                    // SAFETY: the address of the title's function, found by its pattern.
                    unsafe { std::mem::transmute(set) };
                // The flags the title's own two cheats pass: (0, 1, 1) to raise, (1, 1, 1) to lower.
                // SAFETY: the title's function with the player's ped, as its cheats call it.
                unsafe { set(ped, level, u32::from(level < now), 1, 1) };
                // And the title's own native for it, which the wanted
                // cheats of the earlier games call.
                if self.natives.find(SET_WANTED_LEVEL_FOR_PED).is_some() {
                    // SAFETY: forwarded from this function's contract.
                    let _ = unsafe { self.native_on(NativeTarget::Ped, SET_WANTED_LEVEL_FOR_PED, &[level as u64]) };
                }
                // Cleared, the HUD kept its stars (run d179): the native that resets the ped's wanted state too.
                if level == 0 && self.natives.find(CLEAR_PLAYER_WANTED_LEVEL).is_some() {
                    // SAFETY: forwarded from this function's contract; PLAYER_PED_ID takes no arguments, and
                    // CLEAR_PLAYER_WANTED_LEVEL the reference's two slots.
                    if let Ok(me) = unsafe { self.native(PLAYER_PED_ID, &[]) }
                        && me[0] != 0
                    {
                        let _ = unsafe { self.native(CLEAR_PLAYER_WANTED_LEVEL, &[me[0], me[1]]) };
                    }
                }
                // SAFETY: forwarded from this function's contract.
                let after = unsafe { self.wanted_level(ped) }.unwrap_or(-1);
                WANTED.store(after, Ordering::Relaxed);
                Ok(format!("wanted level {now} -> {level} asked, now {after}"))
            }
            Request::Time { hour, minute, second } => {
                if !valid_time(hour, minute, second) {
                    return Err(format!("{hour}:{minute}:{second} is not a time of day"));
                }
                let Some(set) = self.at(Site::ClockSet) else { return Err(missing.into()) };
                let before = self.clock();
                let set: unsafe extern "win64" fn(i32, i32, i32) =
                    // SAFETY: the address of the title's function, found by its pattern.
                    unsafe { std::mem::transmute(set) };
                // SAFETY: the title's own setter of the time of day, three numbers in range.
                unsafe { set(hour, minute, second) };
                Ok(format!("time {before:?} -> {:?}", self.clock()))
            }
            Request::Hour(hour) => {
                let (_, minute, _) = self.clock().ok_or("the clock does not read")?;
                // SAFETY: forwarded from this function's contract.
                unsafe { self.perform(&Request::Time { hour, minute, second: 0 }, frame) }
            }
            Request::Hours(by) => {
                let (hour, minute, second) = self.clock().ok_or("the clock does not read")?;
                let hour = (hour + by).rem_euclid(24);
                // SAFETY: forwarded from this function's contract.
                unsafe { self.perform(&Request::Time { hour, minute, second }, frame) }
            }
            Request::ClockPaused(paused) => {
                let at = self.at(Site::ClockPaused).ok_or(missing)?;
                let _ = at;
                // The pause is the time written back on every work pass:
                // the title's own clock setter holds it on the hour it
                // was paused at.
                if paused {
                    let (hour, minute, second) = self.clock().ok_or("the clock does not read")?;
                    *CLOCK_FREEZE.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((hour, minute, second));
                } else {
                    *CLOCK_FREEZE.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                Ok(format!("clock {}", if paused { "stopped" } else { "running" }))
            }
            Request::Weather(index) => {
                let weather = self.weather().ok_or("the weather table does not read")?;
                if index as usize >= weather.hashes.len() {
                    return Err(format!("weather {index}: the title has {} types", weather.hashes.len()));
                }
                let Some(force) = self.at(Site::WeatherForce) else { return Err(missing.into()) };
                let force: unsafe extern "win64" fn(u32, u32) =
                    // SAFETY: the address of the title's function, found by its pattern.
                    unsafe { std::mem::transmute(force) };
                // SAFETY: the title's own function, with a type index below its count and no flag.
                unsafe { force(index, 0) };
                let after = self.weather().map(|w| (w.prev, w.next, w.forced as i32));
                Ok(format!("weather type {index} forced (was {} -> {}), now {after:?}", weather.prev, weather.next))
            }
            Request::WeatherFreeze => {
                let weather = self.weather().ok_or("the weather table does not read")?;
                // SAFETY: forwarded from this function's contract.
                unsafe { self.perform(&Request::Weather(weather.next), frame) }
            }
            Request::WeatherFree => {
                let Some(clear) = self.at(Site::WeatherClear) else { return Err(missing.into()) };
                let clear: unsafe extern "win64" fn() =
                    // SAFETY: the address of the title's function, found by its pattern.
                    unsafe { std::mem::transmute(clear) };
                // SAFETY: the title's own function, which takes nothing.
                unsafe { clear() };
                Ok("weather runs again".into())
            }
            Request::Warp { to, relative, frames } => {
                if !warp_allowed() {
                    return Err("moving the ped is an experiment: VICTORY_GAME_ACTIONS_WARP=1 allows it".into());
                }
                let here = self.position().ok_or("no player")?;
                let to = if relative { [here[0] + to[0], here[1] + to[1], here[2] + to[2]] } else { to };
                *WARP.lock().unwrap_or_else(|e| e.into_inner()) = Some((to, frames.max(1)));
                Ok(format!("ped at {here:?}: its position is written as {to:?} for {frames} frames"))
            }
            Request::Spawn(key) => {
                self.ped().ok_or("no player")?;
                let spawn = self.spawn_function()?;
                // Its answer is read too: a handle or a flag says whether
                // the spawn took, where silence says nothing.
                let call: unsafe extern "win64" fn(u64) -> u64 =
                    // SAFETY: the function the title's vehicle cheats call, taken from their code.
                    unsafe { std::mem::transmute(spawn) };
                // SAFETY: what the title's vehicle cheats do on this thread: the spawn with a model's key.
                let answer = unsafe { call(key) };
                // A few seconds on, the vehicle it made is stripped of
                // its locks and tracker (see `work`), set on the ground
                // under it (the spawn's call takes no place: its Z is
                // asked for once the spot's collision streams in), and
                // the spawn check puts it in front of the player.
                SPAWN_CLEAN
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(frame + 90);
                // The settle — find the closest vehicle and set it down
                // in front of the player — is only for cars, bikes and
                // motos: for boats, aircraft and the rest the title's
                // own drop, spawn at 10 m and nothing more, is kept.
                let settle = crate::vehicles::VEHICLES.iter().any(|v| {
                    model_key(v.model) == key && matches!(v.kind, "Cars" | "Motorcycles & bicycles")
                });
                if settle {
                    SPAWN_SETTLE
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((frame + 45, 4));
                }
                Ok(format!(
                    "vehicle {key:#018x} asked of the title's spawn (+{:#x}), answered {answer:#x}",
                    spawn - self.base
                ))
            }
            Request::God(on) => {
                GOD.store(on, Ordering::Relaxed);
                GOD_AT.store(frame, Ordering::Relaxed);
                // SAFETY: forwarded from this function's contract; PLAYER_PED_ID takes no arguments.
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                // SAFETY: as above; SET_ENTITY_INVINCIBLE with the reference's two slots and on or off.
                unsafe { self.native(SET_ENTITY_INVINCIBLE, &[me[0], me[1], u64::from(on)]) }?;
                Ok(format!("god mode {} (the player's reference {:#x} {:#x})", if on { "on" } else { "off" }, me[0], me[1]))
            }
            Request::Teleport { to } => {
                // SAFETY: forwarded from this function's contract; PLAYER_PED_ID takes no arguments.
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                let mut to = to;
                // A spot file gives no height (z = 0): ask the title for
                // the ground under the spot and stand on it; when the
                // ground is not streamed yet the ped is put at least 20 m
                // up (never underground) and the deferred ground snap,
                // retried while the area loads, sets it down.
                let mut needs_snap = false;
                if to[2].abs() < 0.5 {
                    needs_snap = true;
                    SNAP_LEFT.store(16, Ordering::Relaxed);
                    SNAP_AT.store(frame + 45, Ordering::Relaxed);
                    // The spot's collision is asked for first: the
                    // ground query below — and the snap's retries —
                    // find the terrain only once it has streamed in,
                    // not the void under the map.
                    let [x0, y0, z0] = to.map(f32::to_bits);
                    let spot = [
                        u64::from(x0) | u64::from(y0) << 32,
                        u64::from(z0),
                    ];
                    // SAFETY: as above; both take the place's two slots.
                    let _ = unsafe { self.native(REQUEST_COLLISION_AT_COORD, &spot) };
                    // SAFETY: as above; the sphere's place, its radius
                    // and the control flags.
                    let _ = unsafe {
                        self.native(
                            LOAD_SCENE_START_SPHERE,
                            &[spot[0], spot[1], 500.0f32.to_bits() as u64, 0],
                        )
                    };
                    *SNAP_XY.lock().unwrap_or_else(|e| e.into_inner()) = Some((to[0], to[1]));
                    let [x, y, _] = to.map(f32::to_bits);
                    let mut ground = [0u64; 2];
                    let mut normal = [0u64; 2];
                    // The spot's z is a placeholder (0): the ground is
                    // asked for from high above, or the query looks under
                    // the map and finds nothing.
                    let args = [
                        u64::from(x) | u64::from(y) << 32,
                        3000.0f32.to_bits() as u64,
                        std::ptr::from_mut(&mut ground).cast::<u8>() as usize as u64,
                        std::ptr::from_mut(&mut normal).cast::<u8>() as usize as u64,
                    ];
                    // SAFETY: as above; the native writes two Vector3s
                    // through the two pointers, each buffer 16 bytes.
                    if let Ok(out) = unsafe { self.native(GET_GROUND_Z_AND_NORMAL, &args) }
                        && out[0] != 0
                    {
                        // z is the third float: the low half of the
                        // second slot, as the coords are packed. An
                        // exact 0.0 is the failed query's leftover, not
                        // a place — sea level is never exactly zero.
                        let gz = f32::from_bits(ground[1] as u32);
                        if gz.is_finite() && gz.abs() > 0.01 && gz.abs() < 1.0e5 {
                            to[2] = gz + 0.5;
                        }
                    }
                    if to[2].abs() < 0.5 {
                        // No ground answered (the area is not streamed):
                        // 20 m up, the snap retries set the ped down.
                        to[2] = 20.0;
                    }
                }
                let [x, y, z] = to.map(f32::to_bits);
                let place = [u64::from(x) | u64::from(y) << 32, u64::from(z)];
                // The three axis flags off and the area cleared, as the studio's earlier games' trainers call it
                // (what the flags do here is not checked); the last float 0.
                // SAFETY: as above; SET_ENTITY_COORDS with its nine slots.
                unsafe { self.native(SET_ENTITY_COORDS, &[me[0], me[1], place[0], place[1], 0, 0, 0, 1, 0]) }?;
                // A spot file gives no height (z = 0): once the ground has
                // had time to stream in, set the ped back on it (retried).
                if needs_snap {
                    SNAP_LEFT.store(8, Ordering::Relaxed);
                    SNAP_AT.store(frame + 45, Ordering::Relaxed);
                }
                // SAFETY: forwarded from this function's contract.
                let world = unsafe { self.world_position() };
                Ok(format!(
                    "the player set at ({:.1}, {:.1}, {:.1}); now at {world:?} in the world ({:?} as the ped keeps it)",
                    to[0],
                    to[1],
                    to[2],
                    self.position()
                ))
            }
            Request::Waypoint => {
                // SAFETY: forwarded from this function's contract; both take no arguments.
                let (active, coords) = unsafe {
                    (
                        self.native(IS_WAYPOINT_ACTIVE, &[]),
                        self.native(GET_ACTIVE_WAYPOINT_COORDS, &[]),
                    )
                };
                if active.is_ok_and(|out| out[0] == 0) {
                    return Err("no waypoint is set on the map".into());
                }
                let out = coords.map_err(|why| format!("the waypoint's place does not read: {why}"))?;
                let to = [out[0] as u32, (out[0] >> 32) as u32, out[1] as u32].map(f32::from_bits);
                if !to.iter().all(|c| c.is_finite() && c.abs() < 1.0e6) {
                    return Err(format!("the waypoint's place does not read: {to:?}"));
                }
                // SAFETY: forwarded from this function's contract.
                unsafe { self.perform(&Request::Teleport { to }, frame) }
            }
            Request::Lift(by) => {
                // SAFETY: forwarded from this function's contract.
                let [x, y, z] = unsafe { self.world_position() }.ok_or("the player's place in the world does not read")?;
                // SAFETY: as above.
                unsafe { self.perform(&Request::Teleport { to: [x, y, z + by] }, frame) }
            }
            Request::VehicleClean => {
                // SAFETY: as above; the player's ped, then its vehicle
                // (the last one, else the closest within 40 m).
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                let last = unsafe { self.native(GET_PLAYERS_LAST_VEHICLE, &[])? };
                let veh = if last[0] != 0 {
                    [last[0], last[1]]
                } else {
                    let here = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }?;
                    let (x, y) = (
                        f32::from_bits(here[0] as u32),
                        f32::from_bits((here[0] >> 32) as u32),
                    );
                    let z = f32::from_bits(here[1] as u32);
                    let [xb, yb, zb] = [x, y, z].map(f32::to_bits);
                    let pos = [u64::from(xb) | u64::from(yb) << 32, u64::from(zb)];
                    let near = unsafe {
                        self.native(
                            GET_CLOSEST_VEHICLE,
                            &[pos[0], pos[1], 40.0f32.to_bits() as u64, 0, 0],
                        )
                    }?;
                    if near[0] == 0 {
                        return Err("no vehicle near the player".into());
                    }
                    [near[0], near[1]]
                };
                // SAFETY: as above; the strip's natives take the two
                // references' slots.
                unsafe { self.strip_vehicle(veh, [me[0], me[1]]) }
            }
            Request::Native { hash, ref args } => {
                // SAFETY: forwarded from this function's contract; the arguments are the asker's.
                let out = unsafe { self.native(hash, args) }?;
                Ok(format!("native {hash:#018x} {args:x?}: {out:x?}"))
            }
            Request::Flag { id } => {
                let f = flag(id).ok_or_else(|| format!("{id}: not a flag"))?;
                let on = FLAGS_ON.lock().unwrap_or_else(|e| e.into_inner()).contains(id);
                let (hash, args) = if on { f.on } else { f.off };
                // SAFETY: forwarded from this function's contract.
                unsafe { self.native_on(f.target, hash, args) }?;
                // vehicle.god marks the vehicle itself invincible and
                // keeps its engine and body health topped up: the damage
                // switch alone left the engine's life falling, and a
                // vehicle made after the toggle got neither.
                if id == "vehicle.god" {
                    let on_u = u64::from(on);
                    let no_u = u64::from(!on);
                    for (hash, args) in [
                        (SET_ENTITY_INVINCIBLE, vec![on_u]),
                        (SET_VEHICLE_ENGINE_CAN_DEGRADE, vec![no_u]),
                        (SET_VEHICLE_PARTS_DAMAGE_ENABLED, vec![no_u]),
                        (SET_DISABLE_VEHICLE_PETROL_TANK_DAMAGE, vec![on_u]),
                    ] {
                        // SAFETY: as above; each takes the vehicle's slots then its own.
                        let _ = unsafe { self.native_on(f.target, hash, &args) };
                    }
                    if on {
                        for (hash, hp) in [
                            (SET_VEHICLE_ENGINE_HEALTH, F1000),
                            (SET_VEHICLE_BODY_HEALTH, F1000),
                            (SET_VEHICLE_PETROL_TANK_HEALTH, F1000),
                        ] {
                            // SAFETY: as above; a float health.
                            let _ = unsafe { self.native_on(f.target, hash, &[hp]) };
                        }
                    }
                }
                Ok(format!("{id} {} ({hash:#018x} on {:?})", if on { "on" } else { "off" }, f.target))
            }
            Request::NativeOn { target, hash, ref args } => {
                // SAFETY: forwarded from this function's contract.
                let out = unsafe { self.native_on(target, hash, args) }?;
                Ok(format!("native {hash:#018x} on {target:?} {args:x?}: {out:x?}"))
            }
            Request::Vignette => {
                // SAFETY: forwarded from this function's contract.
                unsafe { self.vignette_off() };
                Ok("zeroed the animpostfx stacks' strength".into())
            }
            // SAFETY: forwarded from this function's contract.
            Request::ClearArea => {
                // SAFETY: as above; GET_ENTITY_COORDS with the flag.
                let me = unsafe { self.native(PLAYER_PED_ID, &[])? };
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                // SAFETY: as above; GET_ENTITY_COORDS with the flag.
                let at = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }?;
                // The place as the ABI's Vector3 (x|y packed, z), then
                // the radius — the earlier split of x and y into two
                // slots read as a different point entirely.
                let args = [
                    at[0],
                    at[1],
                    50.0f32.to_bits() as u64,
                    0,
                ];
                // SAFETY: as above; CLEAR_AREA's four slots.
                let _ = unsafe { self.native(CLEAR_AREA, &args) };
                Ok("clear area asked for a 50 m radius".into())
            }
            Request::RevealMap => {
                // SAFETY: as above; GET_ENTITY_COORDS with the flag.
                let me = unsafe { self.native(PLAYER_PED_ID, &[])? };
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                let at = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }?;
                let (x, y) = (
                    f32::from_bits(at[0] as u32),
                    f32::from_bits((at[0] >> 32) as u32),
                );
                // The fog's updates are switched on first — the scripts
                // call _SET_MINIMAP_FOW_SHOULD_UPDATE before revealing.
                // SAFETY: as above; the toggle and a hash of 0.
                let _ = unsafe {
                    self.native(SET_MINIMAP_FOW_SHOULD_UPDATE, &[1, 0])
                };
                // A coarse sweep: the reveal's own radius is unknown,
                // so points every 400 m across a 4 km square, z 0.
                let mut done = 0usize;
                for ix in -10..=10 {
                    for iy in -10..=10 {
                        let (bx, by) = ((x + ix as f32 * 400.0).to_bits() as u64, (y + iy as f32 * 400.0).to_bits() as u64);
                        // SAFETY: as above; pos two slots, a hash slot.
                        let _ = unsafe {
                            self.native(
                                SET_MINIMAP_FOW_REVEAL_COORDINATE,
                                &[bx | (by << 32), 0, 0],
                            )
                        };
                        done += 1;
                    }
                }
                // No RESET_MINIMAP_FOW: it re-applied the fog everywhere
                // instead of lifting it.
                Ok(format!("map reveal asked at {done} points"))
            }
            Request::Info => Ok(unsafe { self.info(frame) }),
            Request::CasinoMoney { .. } => Err("handled above".into()),
        }
    }

    /// The player's place in the world ([`GET_ENTITY_COORDS`] on
    /// PLAYER_PED_ID's reference).
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn world_position(&self) -> Option<[f32; 3]> {
        // SAFETY: forwarded from this function's contract; PLAYER_PED_ID takes no arguments.
        let me = unsafe { self.native(PLAYER_PED_ID, &[]) }.ok()?;
        if me[0] == 0 {
            return None;
        }
        // SAFETY: as above; GET_ENTITY_COORDS with the reference's two slots and its flag.
        let out = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }.ok()?;
        let place = [out[0] as u32, (out[0] >> 32) as u32, out[1] as u32].map(f32::from_bits);
        place.iter().all(|c| c.is_finite() && c.abs() < 1.0e6).then_some(place)
    }

    /// Zeroes the strength of every animpostfx stack the title lists (the
    /// "no vignette" experiment): the stacks by index, each non-zero hash
    /// set to strength 0.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn vignette_off(&self) {
        for i in 0..128u64 {
            // SAFETY: forwarded from this function's contract.
            let Ok(out) = (unsafe { self.native(ANIMPOSTFX_GET_STACKHASH, &[i]) }) else {
                return;
            };
            if out[0] == 0 {
                continue;
            }
            // SAFETY: as above; the stack's hash and a strength of 0.
            let _ = unsafe { self.native(SET_ANIMPOSTFX_STRENGTH, &[out[0], F0]) };
        }
    }

    /// Calls the native `hash` on `target` with `args` after the target's
    /// own slots: the ped's or the vehicle's reference (two slots), the
    /// player's index (one), or nothing.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call, with the arguments
    /// that native takes.
    unsafe fn native_on(&self, target: NativeTarget, hash: u64, args: &[u64]) -> Result<[u64; 4], String> {
        let mut full = Vec::with_capacity(args.len() + 2);
        match target {
            NativeTarget::Ped => {
                // SAFETY: forwarded from this function's contract; PLAYER_PED_ID takes no arguments.
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player reference".into());
                }
                full.extend_from_slice(&[me[0], me[1]]);
            }
            NativeTarget::Player => {
                // SAFETY: as above; PLAYER_ID takes no arguments and gives the index.
                let index = unsafe { self.native(PLAYER_ID, &[]) }?;
                full.push(index[0]);
            }
            NativeTarget::Vehicle => {
                // SAFETY: as above; GET_PLAYERS_LAST_VEHICLE takes no arguments.
                let vehicle = unsafe { self.native(GET_PLAYERS_LAST_VEHICLE, &[]) }?;
                if vehicle[0] == 0 {
                    return Err("the player is not in or near a vehicle".into());
                }
                full.extend_from_slice(&[vehicle[0], vehicle[1]]);
            }
            NativeTarget::Global => {}
        }
        full.extend_from_slice(args);
        // SAFETY: forwarded from this function's contract.
        unsafe { self.native(hash, &full) }
    }

    /// The strip a vehicle gets: doors unlocked for everyone, no wanted
    /// influence, its map blip removed and the ped's cop marker gone.
    /// `veh` and `ped` are entity references (two slots each).
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn strip_vehicle(&self, veh: [u64; 2], ped: [u64; 2]) -> Result<String, String> {
        for (hash, args) in [
            (SET_VEHICLE_DOORS_LOCKED, [veh[0], veh[1], 1].as_slice()),
            (SET_VEHICLE_DOORS_LOCKED_FOR_ALL_PLAYERS, [veh[0], veh[1], 0].as_slice()),
            (SET_VEHICLE_DOORS_LOCKED_FOR_PED, [veh[0], veh[1], ped[0], ped[1], 0].as_slice()),
            (SET_VEHICLE_INFLUENCES_WANTED_LEVEL, [veh[0], veh[1], 0].as_slice()),
            (SET_VEHICLE_IS_STOLEN, [veh[0], veh[1], 0].as_slice()),
        ] {
            // SAFETY: forwarded from this function's contract; a failed
            // guess (a form the title does not know) is logged, not fatal.
            if let Err(why) = unsafe { self.native(hash, args) } {
                log(&format!("strip {hash:#018x}: {why}"));
            }
        }
        // The vehicle's own blip, when it has one.
        // SAFETY: as above; GET_BLIP_FROM_ENTITY with a zero hash asks
        // for whatever blip the entity carries.
        if let Ok(blip) = unsafe { self.native(GET_BLIP_FROM_ENTITY, &[veh[0], veh[1], 0]) }
            && blip[0] != 0
        {
            // SAFETY: as above; REMOVE_BLIP takes the blip's handle.
            let _ = unsafe { self.native(REMOVE_BLIP, &[blip[0]]) };
        }
        // SAFETY: as above; _REMOVE_COP_BLIP_FROM_PED takes the ped.
        let _ = unsafe { self.native(REMOVE_COP_BLIP_FROM_PED, &[ped[0], ped[1]]) };
        // The tracking trail and the damage events, each a guess: a form
        // the title does not know is logged, not fatal.
        for hash in [REMOVE_ENTITY_FROM_TRACKING_TRAILS, UNTRACK_ENTITY_DAMAGE_EVENTS] {
            // SAFETY: as above; the entity's two slots.
            if let Err(why) = unsafe { self.native(hash, &[veh[0], veh[1]]) } {
                log(&format!("strip {hash:#018x}: {why}"));
            }
        }
        Ok(format!("vehicle {:#x} {:#x} stripped", veh[0], veh[1]))
    }

    /// Calls the native with `hash` ([`call_native`]); its first four
    /// result slots.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call, with the arguments
    /// that native takes.
    unsafe fn native(&self, hash: u64, args: &[u64]) -> Result<[u64; 4], String> {
        let rva = self.natives.find(hash).ok_or_else(|| format!("native {hash:#018x}: not found in this executable"))?;
        if args.len() > NATIVE_SLOTS {
            return Err(format!("native {hash:#018x}: at most {NATIVE_SLOTS} arguments"));
        }
        // SAFETY: a handler the scan found in the image; the rest is the caller's contract.
        Ok(unsafe { call_native(self.base + rva as usize, args) })
    }

    /// The title's vehicle spawn: the function its vehicle cheats call with
    /// their model's key, read from their code through the cheat table
    /// ([`spawn_call_target`]). Every handler of that form must call the
    /// same function, inside the image, and there must be two or more of
    /// them, or the table is not what it was taken for.
    fn spawn_function(&self) -> Result<usize, String> {
        let table = self.at(Site::CheatTable).ok_or("the title's cheat table was not found")?;
        let mut target = None;
        let mut seen = 0;
        for slot in 0..places::CHEATS as usize {
            let Some(handler) = mem::read_u64(table + slot * 8).map(|v| v as usize) else { continue };
            if !(self.base..self.base + self.size).contains(&handler) {
                continue;
            }
            let Some(code) = mem::read_vec(handler, 19) else { continue };
            let Some(to) = spawn_call_target(&code, handler) else { continue };
            if target.is_some_and(|t| t != to) {
                return Err("the vehicle cheats call different functions".into());
            }
            target = Some(to);
            seen += 1;
        }
        match target {
            Some(to) if seen >= 2 && (self.base..self.base + self.size).contains(&to) => Ok(to),
            _ => Err(format!("the title's vehicle spawn was not found ({seen} cheats of its form)")),
        }
    }

    /// What the runtime sees of the title now.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn info(&self, frame: u64) -> String {
        use std::fmt::Write as _;
        let mut s = format!(
            "info at update {frame}: hook thread {}, work thread {}, work ran at once {} times and later {} times\n",
            HOOK_THREAD.load(Ordering::Relaxed),
            WORK_THREAD.load(Ordering::Relaxed),
            RAN_AT_ONCE.load(Ordering::Relaxed),
            RAN_LATER.load(Ordering::Relaxed),
        );
        let ped = self.ped();
        // SAFETY: forwarded from this function's contract.
        let world = unsafe { self.world_position() };
        let _ = writeln!(
            s,
            "  player ped {ped:x?}, in the world {world:?}, position as the ped keeps it {:?}, forward {:?}",
            self.position(),
            self.forward()
        );
        // The global the player hook reads: the vehicle the player is in, null on foot.
        let vehicle = self.at(Site::PlayerVehicle).and_then(mem::read_u64);
        let _ = writeln!(s, "  player's vehicle {vehicle:x?}");
        // SAFETY: forwarded from this function's contract.
        let wanted = ped.and_then(|ped| unsafe { self.wanted_level(ped) });
        let _ = writeln!(s, "  wanted level {wanted:?}, clock {:?}", self.clock());
        match self.weather() {
            Some(w) => {
                let names: Vec<String> = w
                    .hashes
                    .iter()
                    .map(|h| match WEATHER_NAMES.iter().find(|n| joaat(n) == *h) {
                        Some(name) => (*name).to_owned(),
                        None => format!("{h:08x}"),
                    })
                    .collect();
                let _ = writeln!(
                    s,
                    "  weather: {} types {names:?}, previous {}, next {}, forced {}",
                    w.hashes.len(),
                    w.prev,
                    w.next,
                    w.forced as i32
                );
            }
            None => s.push_str("  weather: the table does not read\n"),
        }
        if let Some(table) = self.at(Site::CheatTable) {
            let entries: Vec<String> = (0..places::CHEATS as usize)
                .map(|i| match mem::read_u64(table + i * 8) {
                    Some(v) if (self.base..self.base + self.size).contains(&(v as usize)) => {
                        format!("{:x}", v as usize - self.base)
                    }
                    Some(v) => format!("?{v:x}"),
                    None => "unreadable".into(),
                })
                .collect();
            let _ = writeln!(s, "  cheat handlers (offsets in the image): {entries:?}");
        }
        s.push_str(&format!("  not found: {:?}", self.sites.missing));
        s
    }

    /// Our work on the title's thread: what was asked, then what is kept
    /// up.
    ///
    /// # Safety
    /// On the title's thread, from the deferred call.
    unsafe fn work(&self) {
        // The trainer's switch off: drop what was queued and keep nothing
        // up (god mode, never wanted, the clock sync).
        if !crate::trainer_enabled() {
            QUEUE.lock().unwrap_or_else(|e| e.into_inner()).clear();
            return;
        }
        let frame = FRAMES.load(Ordering::Relaxed);
        let asked: Vec<Request> = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for request in asked {
            // SAFETY: forwarded from this function's contract.
            match unsafe { self.perform(&request, frame) } {
                Ok(line) => log(&format!("update {frame}: {line}")),
                Err(why) => log(&format!("update {frame}: {request:?} not done: {why}")),
            }
        }
        let never = NEVER_WANTED.load(Ordering::Relaxed);
        if (SAMPLE.swap(false, Ordering::Relaxed) || never)
            && self.sites.has(WANTED_SITES)
            && let Some(ped) = self.ped()
        {
            // SAFETY: forwarded from this function's contract.
            let level = unsafe { self.wanted_level(ped) }.unwrap_or(-1);
            WANTED.store(level, Ordering::Relaxed);
            if never && level > 0 {
                // SAFETY: forwarded from this function's contract.
                if let Err(why) = unsafe { self.perform(&Request::Wanted(0), frame) } {
                    log(&format!("update {frame}: never wanted: {why}"));
                }
            }
        }
        if MONEY_SAMPLE.swap(false, Ordering::Relaxed)
            && let Ok(me) = unsafe { self.native(PLAYER_PED_ID, &[]) }
            && me[0] != 0
            && let Ok(out) = unsafe { self.native(GET_PED_MONEY, &[me[0], me[1]]) }
        {
            MONEY.store(i64::from(out[0] as u32 as i32), Ordering::Relaxed);
        }
        // Infinite fuel and nitro: the tank's fraction, its floor and the
        // nitro level are set back to full, so neither runs out.
        if FUEL_KEEP.load(Ordering::Relaxed) && frame.is_multiple_of(30) {
            for (hash, args) in [
                (SET_MIN_FUEL_LEVEL, &[F1][..]),
                (SET_PETROL_LEVEL_FRACTION, &[F1][..]),
                (SET_NITROUS_LEVEL, &[F1][..]),
            ] {
                // SAFETY: forwarded from this function's contract; on foot
                // the vehicle lookup fails and the call is skipped.
                let _ = unsafe { self.native_on(NativeTarget::Vehicle, hash, args) };
            }
        }
        // The player's place in the world is kept fresh only while the
        // menu is open: nothing runs for it before the trainer is used.
        if WORLD_ON.load(Ordering::Relaxed)
            && (crate::is_open() || TEST_WORLD.load(Ordering::Relaxed))
            && frame >= WORLD_AT.load(Ordering::Relaxed) + WORLD_EVERY
        {
            WORLD_AT.store(frame, Ordering::Relaxed);
            // SAFETY: forwarded from this function's contract.
            if let Some(place) = unsafe { self.world_position() } {
                *WORLD.lock().unwrap_or_else(|e| e.into_inner()) = Some(place);
            }
        }
        if GOD.load(Ordering::Relaxed) && frame >= GOD_AT.load(Ordering::Relaxed) + GOD_EVERY {
            // SAFETY: forwarded from this function's contract.
            if let Err(why) = unsafe { self.perform(&Request::God(true), frame) } {
                log(&format!("update {frame}: god mode kept up: {why}"));
            }
        }
        // The menu's flags that ask to be kept up: given to the title
        // again, so a ped or vehicle made anew gets them.
        if FLAGS_ANY.load(Ordering::Relaxed)
            && frame >= FLAGS_AT.load(Ordering::Relaxed) + GOD_EVERY
        {
            let on: Vec<&'static str> = FLAGS_ON
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .copied()
                .filter(|id| flag(id).is_some_and(|f| f.keep))
                .collect();
            for id in on {
                // SAFETY: forwarded from this function's contract.
                if let Err(why) = unsafe { self.perform(&Request::Flag { id }, frame) } {
                    log(&format!("update {frame}: {id} kept up: {why}"));
                }
            }
            // Stored after the calls, as the world's own place is: until
            // then the condition above stays true and the calls would run
            // every update.
            FLAGS_AT.store(frame, Ordering::Relaxed);
        }
        // No traffic: the "this frame" densities at zero, every update.
        if NO_TRAFFIC.load(Ordering::Relaxed) {
            for hash in [
                SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
                SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
                SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
            ] {
                // SAFETY: forwarded from this function's contract; a float multiplier of 0.
                if let Err(why) = unsafe { self.native(hash, &[F0]) } {
                    log(&format!("update {frame}: no traffic: {why}"));
                }
            }
        }
        // No vignette: the stacks' strengths are zeroed again now and then,
        // as the title may play them back.
        if VIGNETTE_OFF.load(Ordering::Relaxed) && frame.is_multiple_of(240) {
            // SAFETY: forwarded from this function's contract.
            unsafe { self.vignette_off() };
        }
        // The clock pause: the frozen time of day written back through
        // the title's own setter, so the game clock loops on that hour.
        if let Some((hour, minute, second)) =
            *CLOCK_FREEZE.lock().unwrap_or_else(|e| e.into_inner())
            && let Some(set) = self.at(Site::ClockSet)
        {
            let set: unsafe extern "win64" fn(i32, i32, i32) =
                // SAFETY: the address of the title's function, found by its pattern.
                unsafe { std::mem::transmute(set) };
            // SAFETY: the title's own setter of the time of day.
            unsafe { set(hour, minute, second) };
        }
        // Spawns' clean-up, a few seconds on each: the vehicle the spawn
        // made (the closest one) is stripped of its locks and tracker.
        let due: Vec<u64> = {
            let mut pending = SPAWN_CLEAN.lock().unwrap_or_else(|e| e.into_inner());
            let (ready, keep): (Vec<_>, Vec<_>) =
                pending.drain(..).partition(|at| frame >= *at);
            *pending = keep;
            ready
        };
        for _ in due {
            let cleaned = (|| -> Result<Option<String>, String> {
                // SAFETY: as above; the player's place, the closest
                // vehicle within 40 m of it, then the strip.
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player".into());
                }
                let here = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }?;
                let (x, y) = (
                    f32::from_bits(here[0] as u32),
                    f32::from_bits((here[0] >> 32) as u32),
                );
                let z = f32::from_bits(here[1] as u32);
                let [xb, yb, zb] = [x, y, z].map(f32::to_bits);
                let pos = [u64::from(xb) | u64::from(yb) << 32, u64::from(zb)];
                let veh = unsafe {
                    self.native(
                        GET_CLOSEST_VEHICLE,
                        &[pos[0], pos[1], 40.0f32.to_bits() as u64, 0, 0],
                    )
                }?;
                if veh[0] == 0 {
                    return Ok(None);
                }
                // SAFETY: as above; the strip's natives take the two
                // references' slots.
                unsafe { self.strip_vehicle([veh[0], veh[1]], [me[0], me[1]]) }.map(Some)
            })();
            match cleaned {
                Ok(Some(line)) => log(&format!("update {frame}: spawn clean-up: {line}")),
                Ok(None) => {}
                Err(why) => log(&format!("update {frame}: spawn clean-up: {why}")),
            }
        }
        // A spawn's settle: the vehicle the title dropped is found again
        // (the closest within 60 m) and put down in front of the player,
        // at the player's own height + 0.1 m — the ground query kept
        // answering the void's z 0.0 and the car flew forever.
        let settle: Vec<(u64, u8)> = {
            let mut pending = SPAWN_SETTLE.lock().unwrap_or_else(|e| e.into_inner());
            let (ready, keep): (Vec<_>, Vec<_>) =
                pending.drain(..).partition(|(at, _)| frame >= *at);
            *pending = keep;
            ready
        };
        for (_, tries) in settle {
            let snapped = (|| -> Result<Option<String>, String> {
                // SAFETY: as above; the player's place and way forward,
                // the closest vehicle within 60 m, then its own place.
                let me = unsafe { self.native(PLAYER_PED_ID, &[]) }?;
                if me[0] == 0 {
                    return Err("no player".into());
                }
                let here = unsafe { self.native(GET_ENTITY_COORDS, &[me[0], me[1], 1]) }?;
                let (px, py, pz) = (
                    f32::from_bits(here[0] as u32),
                    f32::from_bits((here[0] >> 32) as u32),
                    f32::from_bits(here[1] as u32),
                );
                let fwd = unsafe { self.native(GET_ENTITY_FORWARD_VECTOR, &[me[0], me[1]]) }?;
                let (fx, fy) = (
                    f32::from_bits(fwd[0] as u32),
                    f32::from_bits((fwd[0] >> 32) as u32),
                );
                // Four metres ahead, at the player's height + 0.1 m.
                let (tx, ty, tz) = (px + fx * 4.0, py + fy * 4.0, pz + 0.1);
                let [xb, yb, zb] = [px, py, pz].map(f32::to_bits);
                let pos = [u64::from(xb) | u64::from(yb) << 32, u64::from(zb)];
                let veh = unsafe {
                    self.native(
                        GET_CLOSEST_VEHICLE,
                        &[pos[0], pos[1], 60.0f32.to_bits() as u64, 0, 0],
                    )
                }?;
                if veh[0] == 0 {
                    return Err("no vehicle near the player yet".into());
                }
                let at = unsafe { self.native(GET_ENTITY_COORDS, &[veh[0], veh[1], 1]) }?;
                let (vx, vy, vz) = (
                    f32::from_bits(at[0] as u32),
                    f32::from_bits((at[0] >> 32) as u32),
                    f32::from_bits(at[1] as u32),
                );
                let (dx, dy, dz) = (vx - tx, vy - ty, vz - tz);
                if dx * dx + dy * dy + dz * dz < 4.0 {
                    return Ok(Some(format!(
                        "vehicle {:#x} {:#x} already in place",
                        veh[0], veh[1]
                    )));
                }
                let [txb, tyb, tzb] = [tx, ty, tz].map(f32::to_bits);
                let place = [u64::from(txb) | u64::from(tyb) << 32, u64::from(tzb)];
                // SAFETY: as above; SET_ENTITY_COORDS' nine slots on the
                // vehicle's reference.
                unsafe {
                    self.native(
                        SET_ENTITY_COORDS,
                        &[veh[0], veh[1], place[0], place[1], 0, 0, 0, 1, 0],
                    )
                }?;
                Ok(Some(format!(
                    "vehicle {:#x} {:#x} set 4 m ahead at z {tz:.1}",
                    veh[0], veh[1]
                )))
            })();
            match snapped {
                Ok(Some(line)) => log(&format!("update {frame}: spawn settle: {line}")),
                Ok(None) => {}
                Err(why) => {
                    // No vehicle found yet: a few more tries, then the
                    // spawn is left as the title dropped it.
                    if tries > 1 {
                        SPAWN_SETTLE
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push((frame + 45, tries - 1));
                    } else {
                        log(&format!("update {frame}: spawn settle: {why}"));
                    }
                }
            }
        }
        if CLOCK_SYNC.load(Ordering::Relaxed) && self.sites.has(CLOCK_SITES) {
            let (hour, minute, second) = local_time();
            if self.clock().is_some_and(|(h, m, _)| (h, m) != (hour, minute)) {
                // SAFETY: forwarded from this function's contract.
                let _ = unsafe { self.perform(&Request::Time { hour, minute, second }, frame) };
            }
        }
        // A teleport whose spot gave no height (z = 0): set the ped back
        // on the ground once the area has had time to stream in; the
        // ground takes a few tries when the spot is far off.
        let snap = SNAP_AT.load(Ordering::Relaxed);
        if snap != 0 && frame >= snap {
            SNAP_AT.store(0, Ordering::Relaxed);
            let left = SNAP_LEFT.load(Ordering::Relaxed);
            if left > 1 {
                SNAP_LEFT.store(left - 1, Ordering::Relaxed);
                SNAP_AT.store(frame + 45, Ordering::Relaxed);
            }
            // The ground again: the spot's collision has had time to
            // stream in, so the query that failed at teleport time can
            // hit now and set the ped down exactly.
            let xy = *SNAP_XY.lock().unwrap_or_else(|e| e.into_inner());
            let mut landed = false;
            if let Some((x, y)) = xy {
                // The area keeps streaming in while the retries run:
                // the collision and a scene sphere are asked for again
                // at every attempt, not only once at teleport time.
                let [xb0, yb0, zb0] = [x, y, 0.0].map(f32::to_bits);
                let spot = [u64::from(xb0) | u64::from(yb0) << 32, u64::from(zb0)];
                // SAFETY: forwarded from this function's contract; both
                // take the place's two slots.
                let _ = unsafe { self.native(REQUEST_COLLISION_AT_COORD, &spot) };
                let _ = unsafe {
                    self.native(
                        LOAD_SCENE_START_SPHERE,
                        &[spot[0], spot[1], 500.0f32.to_bits() as u64, 0],
                    )
                };
                let [xb, yb, _] = [x, y, 0.0].map(f32::to_bits);
                let mut ground = [0u64; 2];
                let mut normal = [0u64; 2];
                let args = [
                    u64::from(xb) | u64::from(yb) << 32,
                    3000.0f32.to_bits() as u64,
                    std::ptr::from_mut(&mut ground).cast::<u8>() as usize as u64,
                    std::ptr::from_mut(&mut normal).cast::<u8>() as usize as u64,
                ];
                // SAFETY: forwarded from this function's contract; the
                // native writes two Vector3s through the two pointers.
                let gz = unsafe { self.native(GET_GROUND_Z_AND_NORMAL, &args) }
                    .ok()
                    .filter(|out| out[0] != 0)
                    .map(|_| f32::from_bits(ground[1] as u32))
                    // Exact 0.0 is the failed query's leftover, never a
                    // ground — the retry keeps going instead.
                    .filter(|g| g.is_finite() && g.abs() > 0.01 && g.abs() < 1.0e5);
                if let Some(gz) = gz {
                    // SAFETY: as above; the ped's two slots and the
                    // place's, as the teleport writes them.
                    if let Ok(me) = unsafe { self.native(PLAYER_PED_ID, &[]) }
                        && me[0] != 0
                    {
                        let [xa, ya, za] = [x, y, gz + 0.5].map(f32::to_bits);
                        let place = [u64::from(xa) | u64::from(ya) << 32, u64::from(za)];
                        // SAFETY: as above; SET_ENTITY_COORDS' nine slots.
                        let _ = unsafe {
                            self.native(
                                SET_ENTITY_COORDS,
                                &[me[0], me[1], place[0], place[1], 0, 0, 0, 1, 0],
                            )
                        };
                        landed = true;
                        log(&format!("update {frame}: ground snap set the ped at z {gz:.1}"));
                    }
                }
            }
            if !landed {
                // SAFETY: forwarded from this function's contract.
                if let Err(why) = unsafe {
                    self.perform(
                        &Request::NativeOn { target: NativeTarget::Ped, hash: PLACE_ENTITY_ON_GROUND_PROPERLY, args: vec![1] },
                        frame,
                    )
                } {
                    log(&format!("update {frame}: ground snap: {why}"));
                }
            }
            if left <= 1 {
                *SNAP_XY.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // SAFETY: as above; the scene load is let go.
                let _ = unsafe { self.native(LOAD_SCENE_STOP, &[]) };
            }
        }
        let mut warp = WARP.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((to, left)) = *warp {
            let mut bytes = [0u8; 12];
            for (i, v) in to.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            let written = self.ped().is_some_and(|ped| mem::write(ped + places::ENTITY_POSITION_AT, &bytes));
            if left <= 1 || !written {
                log(&format!("update {frame}: position write ended (written {written}); the ped is at {:?}", self.position()));
                *warp = None;
            } else {
                *warp = Some((to, left - 1));
            }
        }
    }
}

fn warp_allowed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GAME_ACTIONS_WARP").is_some_and(|v| v == "1"))
}

/// Whether the title's thread has something of ours to do this frame.
fn work_waits(frame: u64) -> bool {
    // The trainer's switch off: nothing is deferred, so the title pays
    // nothing for us.
    if !crate::trainer_enabled() {
        return false;
    }
    // Never waits for the menu's thread: a queue it holds now is looked at
    // next frame.
    let asked = QUEUE.try_lock().is_ok_and(|q| !q.is_empty());
    asked
        || SAMPLE.load(Ordering::Relaxed)
        || WARP.try_lock().is_ok_and(|w| w.is_some())
        // What is kept up is looked at twice a second or so.
        || (frame.is_multiple_of(30) && (NEVER_WANTED.load(Ordering::Relaxed) || CLOCK_SYNC.load(Ordering::Relaxed)))
        || (GOD.load(Ordering::Relaxed) && frame >= GOD_AT.load(Ordering::Relaxed) + GOD_EVERY)
        || SNAP_AT.load(Ordering::Relaxed) != 0
        || (FLAGS_ANY.load(Ordering::Relaxed) && frame >= FLAGS_AT.load(Ordering::Relaxed) + GOD_EVERY)
        // No traffic's densities are "this frame" natives: every update.
        || NO_TRAFFIC.load(Ordering::Relaxed)
        || (WORLD_ON.load(Ordering::Relaxed) && (crate::is_open() || TEST_WORLD.load(Ordering::Relaxed)) && frame >= WORLD_AT.load(Ordering::Relaxed) + WORLD_EVERY)
        // A spawn's clean-up is due, or the clock is frozen on its hour.
        || SPAWN_CLEAN.try_lock().is_ok_and(|c| !c.is_empty())
        || SPAWN_SETTLE.try_lock().is_ok_and(|c| !c.is_empty())
        || CLOCK_FREEZE.try_lock().is_ok_and(|c| c.is_some())
}

/// How many of the title's updates apart god mode is given to the player
/// again while it is on.
const GOD_EVERY: u64 = 60;

/// The title's update step calls this in place of its cheat input
/// function.
pub(super) extern "win64" fn frame_hook() {
    let Some(game) = GAME.get() else { return };
    // SAFETY: the title's own function, called where the title called it,
    // with what it takes: nothing.
    unsafe { (game.cheats_update)() };
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    // The title's update step is its frame: the FPS panel counts it.
    crate::knobs::note_frame();
    if BROKEN.load(Ordering::Relaxed) || !work_waits(frame) {
        return;
    }
    HOOK_THREAD.store(thread_id(), Ordering::Relaxed);
    let closure = Closure {
        data: TICKET.as_ptr().cast(),
        call: deferred,
        copy: copy_ticket,
        drop: drop_ticket,
    };
    IN_HOOK.store(true, Ordering::Relaxed);
    // SAFETY: the title's deferred call, as its cheat input function calls
    // it for a typed cheat: the cheats' queue and a closure of four words,
    // which it copies before it returns.
    unsafe { (game.defer)(places::CHEAT_QUEUE, &closure) };
    IN_HOOK.store(false, Ordering::Relaxed);
}

/// What the title's queue calls: at once when the thread is not inside a
/// parallel update, else at the queue's next point of rest.
unsafe extern "win64" fn deferred(_ticket: *mut u32) {
    let Some(game) = GAME.get() else { return };
    if IN_HOOK.load(Ordering::Relaxed) {
        RAN_AT_ONCE.fetch_add(1, Ordering::Relaxed);
    } else {
        RAN_LATER.fetch_add(1, Ordering::Relaxed);
    }
    WORK_THREAD.store(thread_id(), Ordering::Relaxed);
    // SAFETY: this is the deferred call, on the title's thread.
    if catch_unwind(AssertUnwindSafe(|| unsafe { game.work() })).is_err() {
        BROKEN.store(true, Ordering::Relaxed);
        eprintln!("VIctory: game actions: the trainer's work in the title failed; nothing more is done there");
    }
}

/// Copies the closure's argument into the title's queue.
unsafe extern "win64" fn copy_ticket(to: *mut u32, from: *const u32) {
    if !to.is_null() && !from.is_null() {
        // SAFETY: the queue's storage for one entry and our ticket: four bytes each.
        unsafe { to.write_unaligned(from.read_unaligned()) };
    }
}

unsafe extern "win64" fn drop_ticket(_ticket: *mut u32) {}

fn ask(request: Request) {
    if !crate::trainer_enabled() {
        return;
    }
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push_back(request);
}

/// Where the player's ped is, when the game actions are on and there is
/// one: its place in the world when the natives for it were found (read on
/// the title's thread, the last one read; `None` until then), as the
/// teleport takes it; else the place as the ped keeps it (the title's own
/// global, which its own position function reads). Never one of them for
/// the other.
pub fn position() -> Option<[f32; 3]> {
    if !crate::trainer_enabled() {
        return None;
    }
    let game = GAME.get()?;
    if WORLD_ON.load(Ordering::Relaxed) {
        return *WORLD.lock().unwrap_or_else(|e| e.into_inner());
    }
    game.position()
}

/// The horizontal direction the ped faces, as a unit vector.
pub fn heading() -> Option<[f32; 2]> {
    if !crate::trainer_enabled() {
        return None;
    }
    let v = GAME.get()?.forward()?;
    let len = (v[0] * v[0] + v[1] * v[1]).sqrt();
    (len > 1.0e-3).then(|| [v[0] / len, v[1] / len])
}

/// A teleport through the game actions: the title's own (SET_ENTITY_COORDS)
/// when its natives were found, else the experiment of writing the ped's
/// position (`VICTORY_GAME_ACTIONS_WARP=1`); `None` when neither can be
/// done.
pub fn warp(to: [f32; 3], hold_ms: u32) -> Option<Result<String, String>> {
    if !crate::trainer_enabled() {
        return None;
    }
    let game = GAME.get()?;
    if [PLAYER_PED_ID, SET_ENTITY_COORDS].iter().all(|&hash| game.natives.find(hash).is_some()) {
        return Some(game.ready(&[], true).map(|()| {
            ask(Request::Teleport { to });
            format!("asked the title to set the player at ({:.1}, {:.1}, {:.1})", to[0], to[1], to[2])
        }));
    }
    if !warp_allowed() {
        return None;
    }
    Some(game.ready(&[Site::PlayerPed], true).map(|()| {
        // About 30 updates a second.
        ask(Request::Warp { to, relative: false, frames: (hold_ms / 33).clamp(1, 600) });
        format!("asked the title's thread to write the ped's position ({:.1}, {:.1}, {:.1}); an experiment", to[0], to[1], to[2])
    }))
}

/// The money the ped money native last gave (asks for a new reading on the
/// title's thread at its next update); `None` before the first one.
#[allow(dead_code)]
pub fn ped_money() -> Option<i64> {
    if !crate::trainer_enabled() {
        return None;
    }
    GAME.get()?;
    MONEY_SAMPLE.store(true, Ordering::Relaxed);
    let v = MONEY.load(Ordering::Relaxed);
    (v >= 0).then_some(v)
}

/// The reason every game item gives while the trainer's switch is off.
const TRAINER_OFF: &str =
    "The trainer is off: Settings > Trainer actions, or VICTORY_TRAINER=OFF.";

fn available(id: &str) -> Option<Result<(), String>> {
    if !crate::trainer_enabled() {
        return Some(Err(TRAINER_OFF.into()));
    }
    let game = GAME.get()?;
    Some(match id {
        "player.heal" => game.ready(CHEAT_SITES, true),
        "player.god" => game.ready(&[], true).and_then(|()| {
            [PLAYER_PED_ID, SET_ENTITY_INVINCIBLE]
                .iter()
                .all(|&hash| game.natives.find(hash).is_some())
                .then_some(())
                .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned())
        }),
        id if SPAWNS.contains(&id) => game.ready(CHEAT_SITES, true),
        "player.wanted" | "player.clear_wanted" | "player.never_wanted" => game.ready(WANTED_SITES, true),
        id if CRASHED.contains(&id) => {
            Err("WIP (crash): it crashes the game on this build; disabled.".into())
        }
        id if flag(id).is_some() || ONESHOTS.contains(&id) => {
            game.ready(&[], true).and_then(|()| natives_found(game, id))
        }
        "player.cash" | "player.bank" => money::ready(),
        id if id.starts_with("give.") => money::ready(),
        "player.money" => [SET_PED_MONEY, GET_PED_MONEY, PLAYER_PED_ID]
            .iter()
            .all(|&hash| game.natives.find(hash).is_some())
            .then_some(())
            .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned()),
        // Same for Remove tracer: the strip logs what the title does
        // not know rather than failing, so only the player's side is
        // required up front.
        "vehicle.remove_tracer" => [
            PLAYER_PED_ID,
            GET_ENTITY_COORDS,
        ]
        .iter()
        .all(|&hash| game.natives.find(hash).is_some())
        .then_some(())
        .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned()),
        "vehicle.fuel" => [SET_MIN_FUEL_LEVEL, SET_PETROL_LEVEL_FRACTION, SET_NITROUS_LEVEL, GET_PLAYERS_LAST_VEHICLE]
            .iter()
            .all(|&hash| game.natives.find(hash).is_some())
            .then_some(())
            .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned()),
        "teleport.waypoint" => [IS_WAYPOINT_ACTIVE, GET_ACTIVE_WAYPOINT_COORDS, PLAYER_PED_ID, SET_ENTITY_COORDS]
            .iter()
            .all(|&hash| game.natives.find(hash).is_some())
            .then_some(())
            .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned()),
        "spawn.cheat" | "spawn.sanchez" => game.ready(CHEAT_SITES, true),
        id if id.starts_with("spawn.model.") => game.ready(CHEAT_SITES, true),
        "display.no_vignette" => [ANIMPOSTFX_GET_STACKHASH, SET_ANIMPOSTFX_STRENGTH]
            .iter()
            .all(|&hash| game.natives.find(hash).is_some())
            .then_some(())
            .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned()),
        "world.no_traffic" => {
            [SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME]
                .iter()
                .all(|&hash| game.natives.find(hash).is_some())
                .then_some(())
                .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned())
        }
        "time.hour" | "time.forward" | "time.back" | "time.system" => game.ready(CLOCK_SITES, false),
        "time.paused" => game.ready(PAUSE_SITES, false),
        "weather.type" | "weather.freeze" => game.ready(WEATHER_SITES, false).and_then(|()| {
            game.weather().map(|_| ()).ok_or_else(|| "Not yet: the title's weather types are not loaded.".to_owned())
        }),
        // Toggles with no backend on this build: shown greyed, not
        // silently flipping.
        "vehicle.spawn_inside" | "weapons.explosive_melee" | "weather.wind" | "world.blackout" => {
            Err("Not wired on this build.".into())
        }
        id if id == "world.wip_clear_area" || id == "world.wip_reveal_map" => {
            let needed: &[u64] = match id {
                "world.wip_clear_area" => &[CLEAR_AREA, PLAYER_PED_ID, GET_ENTITY_COORDS],
                _ => &[SET_MINIMAP_FOW_REVEAL_COORDINATE, PLAYER_PED_ID, GET_ENTITY_COORDS],
            };
            needed
                .iter()
                .all(|&hash| game.natives.find(hash).is_some())
                .then_some(())
                .ok_or_else(|| "Not in this executable: the title's natives for it were not found.".to_owned())
        }
        _ => return None,
    })
}

fn value(id: &str) -> Option<Value> {
    if !crate::trainer_enabled() {
        return Some(Value::None);
    }
    let game = GAME.get()?;
    Some(match id {
        "player.wanted" => {
            // Read on the title's thread at its next update; shown from then on.
            SAMPLE.store(true, Ordering::Relaxed);
            Value::Number(f64::from(WANTED.load(Ordering::Relaxed).max(0)))
        }
        "player.never_wanted" => Value::Bool(NEVER_WANTED.load(Ordering::Relaxed)),
        "player.god" => Value::Bool(GOD.load(Ordering::Relaxed)),
        "player.cash" | "give.cash" => money::cash().map(|v| Value::Number(f64::from(v)))?,
        "player.bank" | "give.bank" => money::bank().map(|v| Value::Number(f64::from(v)))?,
        id if flag(id).is_some() => {
            Value::Bool(FLAGS_ON.lock().unwrap_or_else(|e| e.into_inner()).contains(id))
        }
        "player.money" => {
            // Read on the title's thread at its next update; shown from then on.
            MONEY_SAMPLE.store(true, Ordering::Relaxed);
            Value::Number(MONEY.load(Ordering::Relaxed).max(0) as f64)
        }
        "vehicle.fuel" => Value::Bool(FUEL_KEEP.load(Ordering::Relaxed)),
        "display.no_vignette" => Value::Bool(VIGNETTE_OFF.load(Ordering::Relaxed)),
        "spawn.cheat" => Value::Number(SPAWN_CHEAT.load(Ordering::Relaxed).max(0) as f64),
        "world.no_traffic" => Value::Bool(NO_TRAFFIC.load(Ordering::Relaxed)),
        "time.hour" => Value::Number(f64::from(game.clock().map_or(0, |(hour, _, _)| hour))),
        "time.paused" => Value::Bool(CLOCK_FREEZE.lock().unwrap_or_else(|e| e.into_inner()).is_some()),
        "time.system" => Value::Bool(CLOCK_SYNC.load(Ordering::Relaxed)),
        "weather.type" => {
            let shown = game.weather().and_then(|w| {
                let hash = *w.hashes.get(w.next as usize)?;
                WEATHER_NAMES.iter().position(|name| joaat(name) == hash)
            });
            Value::Index(shown.unwrap_or(0))
        }
        "weather.freeze" => Value::Bool(game.weather().is_some_and(|w| w.forced != u32::MAX)),
        _ => return None,
    })
}

/// Adds `amount` to the wallet's cash (bank when `cash` is false): the
/// same plain-memory write the Cash and Bank items make, on the value
/// read a moment before.
fn wallet_add(cash: bool, amount: u32) -> Result<Option<String>, String> {
    let (now, write) = if cash {
        (money::cash(), money::set_cash as fn(u32) -> bool)
    } else {
        (money::bank(), money::set_bank as fn(u32) -> bool)
    };
    let Some(now) = now else {
        money::ready().ok();
        return Err("the wallet is still being found in this run; press again in a few seconds".into());
    };
    let total = now.saturating_add(amount);
    if write(total) {
        Ok(Some(format!("{} {now} -> {total}", if cash { "cash" } else { "bank" })))
    } else {
        Err("the wallet could not be written".into())
    }
}

pub(crate) fn apply(id: &str, value: Value) -> Option<Result<Option<String>, String>> {
    if !crate::trainer_enabled() {
        return Some(Err(TRAINER_OFF.into()));
    }
    let game = GAME.get()?;
    let asked = |request: Request, line: String| -> Result<Option<String>, String> {
        ask(request);
        Ok(Some(line))
    };
    // spawn.model.<name>: the title's own spawn with the name's key.
    if let Some(name) = id.strip_prefix("spawn.model.") {
        return Some(asked(
            Request::Spawn(model_key(name)),
            format!("Asked the title's spawn for the model \"{name}\"."),
        ));
    }
    Some(match (id, value) {
        ("player.heal", _) => asked(
            Request::Cheat(CHEAT_HEALTH),
            "Asked the title for its own health cheat.".into(),
        ),
        (id, _) if SPAWNS.contains(&id) => {
            let number = CHEAT_VEHICLES + SPAWNS.iter().position(|s| *s == id).unwrap_or(0) as u32;
            asked(
                Request::Cheat(number),
                format!("Asked the title for its vehicle cheat {number}. Which vehicle each of the nine holds is not known yet."),
            )
        }
        ("player.wanted", Value::Number(level)) => {
            let level = level.round().clamp(0.0, 6.0) as i32;
            // Shown at once; the title's answer replaces it at its next update.
            WANTED.store(level, Ordering::Relaxed);
            asked(Request::Wanted(level), format!("Asked for wanted level {level}."))
        }
        ("player.clear_wanted", _) => asked(Request::Wanted(0), "Asked for the wanted level to be cleared.".into()),
        ("player.cash", Value::Number(amount)) => {
            let amount = amount.round().clamp(0.0, u32::MAX as f64) as u32;
            if money::set_cash(amount) {
                Ok(Some(format!("Cash on hand set to {amount}.")))
            } else {
                Err("The cash could not be written.".into())
            }
        }
        ("player.bank", Value::Number(amount)) => {
            let amount = amount.round().clamp(0.0, u32::MAX as f64) as u32;
            if money::set_bank(amount) {
                Ok(Some(format!("Bank set to {amount}.")))
            } else {
                Err("The bank could not be written.".into())
            }
        }
        ("player.god", Value::Bool(on)) => {
            // Shown at once; kept up on the title's thread while on.
            GOD.store(on, Ordering::Relaxed);
            asked(
                Request::God(on),
                if on { "God mode: the title is asked to make the player invincible." } else { "God mode off." }.into(),
            )
        }
        (id, Value::Bool(on)) if flag(id).is_some() => {
            // Shown at once; `work` gives a kept flag to the title again.
            let fid = flag(id).map(|f| f.id).expect("a flag");
            let mut on_set = FLAGS_ON.lock().unwrap_or_else(|e| e.into_inner());
            if on { on_set.insert(fid); } else { on_set.remove(fid); }
            FLAGS_ANY.store(!on_set.is_empty(), Ordering::Relaxed);
            drop(on_set);
            asked(
                Request::Flag { id: fid },
                if on { format!("{id}: the title is asked to turn it on.") } else { format!("{id}: off.") },
            )
        }
        (id, _) if ONESHOTS.contains(&id) => {
            let Some((target, hash, args)) = oneshot(id) else { return Some(Err(format!("{id}: not a native item"))) };
            asked(
                Request::NativeOn { target, hash, args: args.to_vec() },
                format!("Asked the title for {id}."),
            )
        }
        ("player.money", Value::Number(amount)) => {
            let amount = amount.round().clamp(0.0, i32::MAX as f64) as u64;
            asked(
                Request::NativeOn { target: NativeTarget::Ped, hash: SET_PED_MONEY, args: vec![amount] },
                format!("Asked the title to set the money to {amount}."),
            )
        }
        ("give.cash", Value::Number(amount)) => {
            let amount = amount.round().clamp(0.0, u32::MAX as f64) as u32;
            if money::set_cash(amount) {
                Ok(Some(format!("Cash on hand set to {amount}.")))
            } else {
                Err("The cash could not be written.".into())
            }
        }
        ("give.bank", Value::Number(amount)) => {
            let amount = amount.round().clamp(0.0, u32::MAX as f64) as u32;
            if money::set_bank(amount) {
                Ok(Some(format!("Bank set to {amount}.")))
            } else {
                Err("The bank could not be written.".into())
            }
        }
        ("give.cash_add_10k", _) => wallet_add(true, 10_000),
        ("give.cash_add_100k", _) => wallet_add(true, 100_000),
        ("give.cash_add_1m", _) => wallet_add(true, 1_000_000),
        ("give.bank_add_100k", _) => wallet_add(false, 100_000),
        ("give.bank_add_1m", _) => wallet_add(false, 1_000_000),
        ("world.wip_clear_area", _) => asked(
            Request::ClearArea,
            "Asked to clear a 50 m radius around you.".into(),
        ),
        ("world.wip_reveal_map", _) => asked(
            Request::RevealMap,
            "Asked to reveal the map's fog of war.".into(),
        ),
        ("vehicle.remove_tracer", _) => asked(
            Request::VehicleClean,
            "Asked to strip the vehicle: doors unlocked, no tracker, no wanted influence.".into(),
        ),
        ("teleport.waypoint", _) => asked(Request::Waypoint, "Asked for the waypoint.".into()),
        ("vehicle.fuel", Value::Bool(on)) => {
            FUEL_KEEP.store(on, Ordering::Relaxed);
            Ok(Some(if on {
                "Infinite fuel and nitro: the tank and the nitro are kept full.".into()
            } else {
                "Fuel and nitro run as the title has them.".into()
            }))
        }
        ("spawn.cheat", Value::Number(n)) => {
            let number = (n.round() as i64).clamp(0, 350) as u32;
            SPAWN_CHEAT.store(i64::from(number), Ordering::Relaxed);
            asked(Request::Cheat(number), format!("Asked the title for its cheat {number}. Which vehicle each holds is not known yet."))
        }
        ("spawn.sanchez", _) => asked(
            Request::Cheat(CHEAT_SANCHES),
            "Asked the title for its cheat 14 — the Sanchez Cross.".into(),
        ),
        ("display.no_vignette", Value::Bool(on)) => {
            VIGNETTE_OFF.store(on, Ordering::Relaxed);
            if on {
                asked(Request::Vignette, "No vignette: the animpostfx stacks' strength is zeroed.".into())
            } else {
                Ok(Some("Vignette effects run as the title has them.".into()))
            }
        }
        ("world.no_traffic", Value::Bool(on)) => {
            NO_TRAFFIC.store(on, Ordering::Relaxed);
            Ok(Some(if on {
                "No traffic: the title's density is held at zero every update.".into()
            } else {
                "Traffic runs again.".into()
            }))
        }
        ("player.never_wanted", Value::Bool(on)) => {
            NEVER_WANTED.store(on, Ordering::Relaxed);
            Ok(Some(if on { "The wanted level is cleared whenever it rises." } else { "The wanted level is the title's again." }.into()))
        }
        ("time.hour", Value::Number(hour)) => {
            let hour = (hour.round() as i32).rem_euclid(24);
            asked(Request::Hour(hour), format!("Asked for {hour}:00."))
        }
        ("time.forward", _) => asked(Request::Hours(1), "Asked for an hour on.".into()),
        ("time.back", _) => asked(Request::Hours(-1), "Asked for an hour back.".into()),
        ("time.paused", Value::Bool(on)) => asked(
            Request::ClockPaused(on),
            if on { "Asked for the clock to stop." } else { "Asked for the clock to run." }.into(),
        ),
        ("time.system", Value::Bool(on)) => {
            CLOCK_SYNC.store(on, Ordering::Relaxed);
            Ok(Some(if on { "The time of day follows the PC's clock." } else { "The time of day is the title's again." }.into()))
        }
        ("weather.type", Value::Index(choice)) => {
            let Some(name) = WEATHER_NAMES.get(choice) else { return Some(Err("No such weather.".into())) };
            match game.weather().map(|w| (index_of(&w.hashes, joaat(name)), w.hashes.len())) {
                Some((Some(index), _)) => asked(Request::Weather(index as u32), format!("Asked for {name}.")),
                Some((None, count)) => Err(format!("The title has no weather type named {name} (it has {count} types).")),
                None => Err("The title's weather types are not loaded.".into()),
            }
        }
        ("weather.freeze", Value::Bool(on)) => asked(
            if on { Request::WeatherFreeze } else { Request::WeatherFree },
            if on { "Asked for the weather to stay as it is." } else { "Asked for the weather to run again." }.into(),
        ),
        _ => return None,
    })
}

/// Runs `VICTORY_GAME_ACTIONS_RUN` on a thread of its own, which only
/// queues.
fn run_script(script: Vec<(f32, Command)>) {
    let spawned = std::thread::Builder::new().name("victory-game-actions".into()).spawn(move || {
        let start = std::time::Instant::now();
        for (at, command) in script {
            let wait = Duration::from_secs_f32(at).saturating_sub(start.elapsed());
            std::thread::sleep(wait);
            let request = match command {
                Command::Do(request) => request,
                Command::WeatherNamed(name) => {
                    let found = GAME.get().and_then(Game::weather).and_then(|w| index_of(&w.hashes, joaat(&name)));
                    match found {
                        Some(index) => Request::Weather(index as u32),
                        None => {
                            log(&format!("at {at} s: the title has no weather type named {name}"));
                            continue;
                        }
                    }
                }
            };
            log(&format!("at {at} s: asking {request:?} (updates so far: {})", FRAMES.load(Ordering::Relaxed)));
            ask(request);
        }
    });
    if spawned.is_err() {
        log("the script's thread could not be started");
    }
}

/// The rest of the install: the actions, when the hook is in. `base` and
/// `info` are the title's mapped image, `sites` what the patterns found,
/// `hooked` whether the call site was rewritten.
///
/// # Safety
/// `base` is the title's executable `info` describes, mapped, and its code
/// may run: only reads of it are done here, and the hook was already made.
pub(super) unsafe fn start(base: usize, info: &Image, sites: Sites, hooked: Result<(), String>) {
    // The found config, first thing in the log every run: which port's
    // image, its build, and what the patterns and the natives scan gave.
    log(&format!(
        "config: module {} @ {base:#x} ({}), title build {}",
        super::module_name().unwrap_or_else(|| "?".into()),
        info.size_of_image,
        super::title_build().unwrap_or_else(|| "?".into()),
    ));
    log(&format!("config: sites {}/{} found", sites.count(), places::SITES));
    for line in &sites.missing {
        log(&format!("config:   not found: {line}"));
    }
    if let Err(why) = &hooked {
        log(&format!("config: hook off: {why}"));
    }
    if hooked.is_err() {
        return;
    }
    let (Some(update), Some(defer)) = (sites.get(Site::CheatsUpdate), sites.get(Site::Defer)) else {
        return;
    };
    // SAFETY: the natives' scan reads the image's code and its unwind
    // table; none of it is written.
    let natives = unsafe { natives::find(base, info) };
    let game = Game {
        base,
        size: info.size_of_image as usize,
        // SAFETY: the addresses of the title's functions, found by their patterns.
        cheats_update: unsafe { std::mem::transmute::<usize, unsafe extern "win64" fn()>(base + update) },
        // SAFETY: as above.
        defer: unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(u32, *const Closure)>(base + defer)
        },
        sites,
        natives,
    };
    log(&format!(
        "config: natives: {} found by their handlers ({} hashes at two handlers, {} shapes outside a function)",
        game.natives.len(),
        game.natives.repeated,
        game.natives.unplaced
    ));
    // SAFETY: the title's image; once.
    let _ = unsafe { super::scriptthread::install(base, game.natives.clone()) };
    WORLD_ON.store(
        [PLAYER_PED_ID, GET_ENTITY_COORDS].iter().all(|&hash| game.natives.find(hash).is_some()),
        Ordering::Relaxed,
    );
    log(&format!(
        "config: on ({}=0 turns it off): the title's cheat update is hooked; {} of {} things found",
        places::ENV,
        game.sites.count(),
        places::SITES,
    ));
    if GAME.set(game).is_err() {
        return;
    }
    crate::knobs::provide_game(crate::knobs::GameHook { available, value, apply });
    provide_player();
    if let Ok(text) = std::env::var("VICTORY_GAME_ACTIONS_RUN") {
        match parse_script(&text) {
            Ok(script) => run_script(script),
            Err(why) => eprintln!("VIctory: game actions   VICTORY_GAME_ACTIONS_RUN not used: {why}"),
        }
    }
}

/// The menu's Teleport page and `leonida.teleport`-style asks: the player's
/// position, heading and moves, through the game actions (the title's own
/// natives when they were found, the ped-position write experiment when
/// allowed). Set once the game actions are in.
fn provide_player() {
    crate::knobs::provide_player(crate::knobs::PlayerHook {
        ready: || {
            let game = GAME.get().ok_or_else(|| crate::knobs::NO_PLAYER.to_string())?;
            game.ready(&[Site::PlayerPed], true)
        },
        position: || {
            GAME.get()
                .and_then(|_| position())
                .ok_or_else(|| "The player's position is not known yet.".to_string())
        },
        heading,
        teleport: |to, hold_ms| {
            warp(to, hold_ms).ok_or_else(|| {
                "Moving the player is not available: the title's natives for it were not found, and VICTORY_GAME_ACTIONS_WARP=1 allows the position write experiment.".to_string()
            })?
        },
        place: |name| {
            // The cities' places, measured in game (metres).
            const CITIES: &[(&str, [f32; 3])] = &[
                ("mount_kalaga", [-4023.0, 7205.6, 65.7]),
                ("grassrivers", [-4901.0, -2512.8, 2.8]),
                ("ambrosia", [-2878.4, 4182.5, 23.7]),
                ("leonida_key", [-2888.6, -6388.4, 4.8]),
                ("port_gellhorn", [-6348.0, 3608.4, 8.1]),
                ("vice_beach", [1711.3, 1502.9, 5.1]),
                ("vice_city", [-701.0, 1130.7, 3.2]),
                ("vice", [-701.0, 1130.7, 3.2]),
            ];
            if let Some((_, to)) = CITIES.iter().find(|(n, _)| *n == name) {
                return Some(*to);
            }
            // Any other name reads VICTORY_TP_<NAME> (upper-cased,
            // non-letters to _) or vp_<name>.txt in the actions folder,
            // "x y z" metres.
            let text = if name == "vice" {
                std::env::var("VICTORY_VICE_CITY")
                    .ok()
                    .or_else(|| std::fs::read_to_string(out_dir().join("vice.txt")).ok())
            } else {
                let key = format!(
                    "VICTORY_TP_{}",
                    name.to_uppercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                        .collect::<String>()
                );
                std::env::var(key)
                    .ok()
                    .or_else(|| std::fs::read_to_string(out_dir().join(format!("vp_{name}.txt"))).ok())
            }?;
            coords3(&text)
        },
    });
}

/// The last three numbers of `text` as a place (x, y, z), when they are
/// finite: "x y z", "name x y z" and {"name":..,"x":..,"y":..,"z":..}
/// all give it (the coordinates are the line's last numbers).
fn coords3(text: &str) -> Option<[f32; 3]> {
    let mut n: Vec<f32> = Vec::new();
    for token in text.split(|c: char| {
        !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
    }) {
        if let Ok(v) = token.parse::<f32>() {
            n.push(v);
        }
    }
    match n.len() {
        3.. => {
            let [x, y, z, ..] = &n[n.len() - 3..] else {
                return None;
            };
            [x, y, z].iter().all(|v| v.is_finite()).then_some([*x, *y, *z])
        }
        _ => None,
    }
}
