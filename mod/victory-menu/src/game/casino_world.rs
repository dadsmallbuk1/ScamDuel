//! The casino's pieces in the world: a slot machine object, the zoom camera,
//! the player held still while playing. Every native here runs inside one of
//! the title's script threads ([`super::scriptthread`]); the casino thread asks
//! and waits for the answer.
//!
//! Credits (required by their licences): the object creation (VI_CREATE_OBJECT_ASYNC
//! with its task token, the task pin/unpin at fixed places, the poll of the task's
//! state) is Kyuhl's in Kerosene (ACDevkit, MIT, `spawn.cpp`, pull request #106) as
//! ported by CptnMath in CptnTrainer (AGPL-3.0 with mandatory attribution — "CptnMath —
//! CptnTrainer", https://github.com/CptnMathh/CptnTrainer); the model key (MurmurHash3
//! x64-128 low 64 of the lower-case name) and the delete are CptnTrainer's; the camera
//! natives' hashes and arguments are letilav0/VISE's (MIT).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::mem;
use super::scriptthread::{self, Ctx, Want};

const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
const GET_ENTITY_HEADING: u64 = 0x91D0_AAF8_3DCF_226A;
const SET_ENTITY_HEADING: u64 = 0xBA3B_9AE4_30D4_63F9;
const SET_ENTITY_VISIBLE: u64 = 0x37B2_7ED0_E86B_4B03;
const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xF7D1_A791_23E6_3D77;
const FREEZE_ENTITY_POSITION: u64 = 0x294E_68AB_8261_0485;
const PLACE_ENTITY_ON_GROUND_PROPERLY: u64 = 0x6188_D2D6_6A78_6EC4;
const DELETE_ENTITY: u64 = 0x42E6_5B68_B32C_7387;
const IS_MODEL_VALID: u64 = 0xF848_F103_C6D3_7271;
const CREATE_OBJECT: u64 = 0xB5D9_3148_0F97_5EE7;
/// The object creation task's type (Kerosene's).
const OBJECT_TASK: u64 = 0x5A67_CA80_1EB4_3EC7;
/// The title's task pin and unpin (1.0.2.1), checked by their first bytes before use.
const TASK_PIN: usize = 0x0381_A110;
const TASK_UNPIN: usize = 0x0205_D410;
const PIN_BYTES: [u8; 13] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38];
const UNPIN_BYTES: [u8; 13] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28];

const CREATE_CAMERA_WITH_PARAMS: u64 = 0xD81D_29F4_6746_6460;
const DESTROY_CAM: u64 = 0x2802_AEBA_B198_1F49;
const SET_CAM_ACTIVE: u64 = 0x9EC7_FF37_78D6_A435;
const RENDER_SCRIPT_CAMS: u64 = 0x1B6B_D1B0_CCD7_EE98;
const POINT_CAM_AT_COORD: u64 = 0xE3C5_BF3D_6B74_C6CB;
const SET_CAM_COORD: u64 = 0x611B_6219_0611_82BE;
const SET_CAM_FOV: u64 = 0x7726_2BD6_D899_91A6;
const DOES_CAM_EXIST: u64 = 0x89B0_28FB_EAC5_2BA8;

/// The camera made (0: none); it lives on the Home script thread.
static CAM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A script reference: two slots, 16-byte aligned (the natives store through it with aligned moves).
#[repr(C, align(16))]
struct Out([u64; 2]);

/// The GTA VI model key: low 64 bits of MurmurHash3_x64_128 (seed 0) of the lower-case name.
pub(crate) fn model_key(name: &str) -> u64 {
    let data = name.to_ascii_lowercase().into_bytes();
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

fn v3(p: [f32; 3]) -> [u64; 2] {
    [u64::from(p[0].to_bits()) | u64::from(p[1].to_bits()) << 32, u64::from(p[2].to_bits())]
}

fn unv3(a: u64, b: u64) -> [f32; 3] {
    [f32::from_bits(a as u32), f32::from_bits((a >> 32) as u32), f32::from_bits(b as u32)]
}

/// Runs `f` in a script thread `want` names and waits (at most `wait`) for its answer.
fn run<T: Send + 'static>(
    want: Want,
    wait: Duration,
    f: impl FnOnce(&Ctx) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    if !scriptthread::open() {
        return Err("the script thread hook is not in place".into());
    }
    let (tx, rx) = mpsc::channel();
    scriptthread::post_to(want, move |ctx| {
        let _ = tx.send(f(ctx));
    });
    rx.recv_timeout(wait).map_err(|_| "no script thread answered in time".to_string())?
}

fn call(ctx: &Ctx, hash: u64, args: &[u64]) -> Result<[u64; 4], String> {
    ctx.native(hash, args).ok_or_else(|| format!("native {hash:#x} is not in this game"))
}

/// The player's place and heading (degrees).
pub(crate) fn player() -> Result<([f32; 3], f32), String> {
    run(Want::Home, Duration::from_secs(2), |ctx| {
        let me = call(ctx, PLAYER_PED_ID, &[])?;
        let at = call(ctx, GET_ENTITY_COORDS, &[me[0], me[1], 1])?;
        let h = call(ctx, GET_ENTITY_HEADING, &[me[0], me[1]])?;
        Ok((unv3(at[0], at[1]), f32::from_bits(h[0] as u32)))
    })
}

/// The names of `names` the game has a model for.
pub(crate) fn valid_models(names: Vec<String>) -> Result<Vec<String>, String> {
    run(Want::Home, Duration::from_secs(5), move |ctx| {
        let mut ok = Vec::new();
        for n in names {
            let v = call(ctx, IS_MODEL_VALID, &[model_key(&n)])?;
            if v[0] & 0xff != 0 {
                ok.push(n);
            }
        }
        Ok(ok)
    })
}

/// A spawned object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Thing {
    pub reference: [u64; 2],
    pub pos: [f32; 3],
    pub heading: f32,
}

/// Spawns the model `key` at `pos` turned to `heading` (degrees), set on the
/// ground, frozen and kept (a mission entity). Waits up to ten seconds.
pub(crate) fn spawn(key: u64, pos: [f32; 3], heading: f32) -> Result<Thing, String> {
    // Submit: in a script that owns the object task type.
    let (holder, thread) = run(Want::OwnsType(OBJECT_TASK), Duration::from_secs(4), move |ctx| {
        let base = ctx.base();
        if mem::read_vec(base + TASK_PIN, 13).as_deref() != Some(&PIN_BYTES[..])
            || mem::read_vec(base + TASK_UNPIN, 13).as_deref() != Some(&UNPIN_BYTES[..])
        {
            return Err("the game's task pin is not what 1.0.2.1 has".into());
        }
        let prog = scriptthread::script_program(ctx.block).ok_or("no script program")?;
        let token = scriptthread::type_token(prog, OBJECT_TASK).ok_or("no object task type here")?;
        let at = v3(pos);
        // Kyuhl's cells: the key, the place over two cells, a zero, the one flag, zeros, the token.
        let cells = [key, at[0], at[1], 0, 1, 0, 0, 0, 0, 0, u64::from(token)];
        let ret = call(ctx, CREATE_OBJECT, &cells)?;
        let task = ret[0] as usize;
        if task == 0 || mem::read_u64(task).is_none() {
            return Err("the object create gave no task".into());
        }
        let mut holder = [0u64; 4];
        // SAFETY: the title's pin (checked above) with a holder that outlives it.
        unsafe {
            std::mem::transmute::<usize, unsafe extern "win64" fn(*mut u64, usize)>(base + TASK_PIN)(
                holder.as_mut_ptr(),
                task,
            )
        };
        if holder[0] as u32 == 0 {
            return Err("could not hold the object task".into());
        }
        Ok((holder, ctx.thread))
    })?;
    // Poll the task in the same script until it is done.
    let until = Instant::now() + Duration::from_secs(10);
    let obj = loop {
        if Instant::now() > until {
            return Err("the object never arrived".into());
        }
        std::thread::sleep(Duration::from_millis(100));
        let done = run(Want::Thread(thread), Duration::from_secs(2), move |ctx| {
            let Some(at) = scriptthread::resolve_task(ctx.block, holder[0] as u32) else { return Ok(None) };
            let Some(q) = mem::read_vec(at, 0x40) else { return Ok(None) };
            if q[0x12] != 5 {
                return Ok(None);
            }
            let mut h = holder;
            // SAFETY: the title's unpin (checked at the submit), once the task is done.
            unsafe { std::mem::transmute::<usize, unsafe extern "win64" fn(*mut u64)>(ctx.base() + TASK_UNPIN)(h.as_mut_ptr()) };
            let word = |o: usize| u64::from_le_bytes(q[o..o + 8].try_into().unwrap_or([0; 8]));
            Ok(Some((word(0x20), [word(0x28), word(0x30)])))
        })?;
        if let Some((err, obj)) = done {
            if err != 0 || obj[0] == 0 {
                return Err(format!("the game refused the object (error {err:#x})"));
            }
            break obj;
        }
    };
    run(Want::Home, Duration::from_secs(2), move |ctx| {
        let [a, b] = obj;
        let _ = call(ctx, SET_ENTITY_VISIBLE, &[a, b, 1]);
        let _ = call(ctx, SET_ENTITY_AS_MISSION_ENTITY, &[a, b, 1, 1]);
        let _ = call(ctx, SET_ENTITY_HEADING, &[a, b, u64::from(heading.to_bits())]);
        let _ = call(ctx, PLACE_ENTITY_ON_GROUND_PROPERLY, &[a, b, 1]);
        let _ = call(ctx, FREEZE_ENTITY_POSITION, &[a, b, 1]);
        let at = call(ctx, GET_ENTITY_COORDS, &[a, b, 1])?;
        let h = call(ctx, GET_ENTITY_HEADING, &[a, b])?;
        Ok(Thing { reference: obj, pos: unv3(at[0], at[1]), heading: f32::from_bits(h[0] as u32) })
    })
}

/// Deletes a spawned object.
pub(crate) fn delete(t: Thing) -> Result<(), String> {
    run(Want::Home, Duration::from_secs(2), move |ctx| {
        let [a, b] = t.reference;
        let _ = call(ctx, SET_ENTITY_AS_MISSION_ENTITY, &[a, b, 1, 1]);
        let mut gone = Out([a, b]);
        call(ctx, DELETE_ENTITY, &[gone.0.as_mut_ptr() as u64, 0])?;
        Ok(())
    })
}

/// Holds the player still (or lets go).
pub(crate) fn freeze_player(on: bool) -> Result<(), String> {
    run(Want::Home, Duration::from_secs(2), move |ctx| {
        let me = call(ctx, PLAYER_PED_ID, &[])?;
        call(ctx, FREEZE_ENTITY_POSITION, &[me[0], me[1], u64::from(on)])?;
        Ok(())
    })
}

/// Blends the view to a scripted camera at `from` looking at `to`, over `ease_ms`.
pub(crate) fn camera_to(from: [f32; 3], to: [f32; 3], fov: f32, ease_ms: u32) -> Result<(), String> {
    run(Want::Home, Duration::from_secs(2), move |ctx| {
        let old = CAM.load(std::sync::atomic::Ordering::Relaxed);
        let exists = old != 0 && call(ctx, DOES_CAM_EXIST, &[old])?[0] & 0xff != 0;
        let cam = if exists {
            let p = v3(from);
            call(ctx, SET_CAM_COORD, &[old, p[0], p[1], 1])?;
            call(ctx, SET_CAM_FOV, &[old, u64::from(fov.to_bits())])?;
            old
        } else {
            let p = v3(from);
            let out = call(
                ctx,
                CREATE_CAMERA_WITH_PARAMS,
                &[u64::from(super::actions::joaat("DEFAULT_SCRIPTED_CAMERA")), p[0], p[1], 0, 0, u64::from(fov.to_bits()), 0, 2],
            )?;
            let h = out[0] & 0xffff_ffff;
            if h == 0 || h == 0xffff_ffff {
                return Err(format!("the game made no camera ({:#x})", out[0]));
            }
            h
        };
        CAM.store(cam, std::sync::atomic::Ordering::Relaxed);
        let t = v3(to);
        call(ctx, POINT_CAM_AT_COORD, &[cam, t[0], t[1]])?;
        if !exists {
            call(ctx, SET_CAM_ACTIVE, &[cam, 1])?;
            call(ctx, RENDER_SCRIPT_CAMS, &[1, u64::from(ease_ms > 0), u64::from(ease_ms), 1, 0, 0])?;
        }
        Ok(())
    })
}

/// Blends back to the gameplay view and destroys the camera.
pub(crate) fn camera_off(ease_ms: u32) -> Result<(), String> {
    run(Want::Home, Duration::from_secs(2), move |ctx| {
        call(ctx, RENDER_SCRIPT_CAMS, &[0, u64::from(ease_ms > 0), u64::from(ease_ms), 1, 0, 0])?;
        let old = CAM.swap(0, std::sync::atomic::Ordering::Relaxed);
        if old != 0 {
            let _ = call(ctx, DESTROY_CAM, &[old, 0]);
        }
        Ok(())
    })
}

/// Facing vector of a heading (degrees): 0 faces +y, positive turns left.
pub(crate) fn facing(heading: f32) -> [f32; 2] {
    let r = heading.to_radians();
    [-r.sin(), r.cos()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_keys_match_the_game() {
        // Keys from Kerosene's object list (read from the running game, via CptnTrainer).
        assert_eq!(model_key("prop_am_vending_snacks_01a"), 0xB82F_4058_E281_CD4F);
        assert_eq!(model_key("prop_am_baits_lure_fw_m_01a"), 0xFCC0_8681_A5D8_4ECF);
        assert_eq!(model_key("PROP_AM_VENDING_SNACKS_01A"), model_key("prop_am_vending_snacks_01a"));
    }

    #[test]
    fn facing_turns_left() {
        let f = facing(90.0);
        assert!((f[0] + 1.0).abs() < 1e-5 && f[1].abs() < 1e-5);
    }
}
