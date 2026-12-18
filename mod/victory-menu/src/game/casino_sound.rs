//! The slot machine's sounds: a small mixer that plays them through Windows'
//! own wave output (`waveOut`), on a thread of its own.
//!
//! The sounds are made by `art/make_casino_sounds.py` (synthesised there,
//! nothing taken from elsewhere) and built into the DLL: 16-bit mono PCM at
//! 44,100 Hz. Several play at once (three reel loops and the effects), each
//! with its own loudness and place between the speakers. The device is opened
//! on the first sound and closed again after a few quiet seconds.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

const RATE: u32 = 44_100;
/// Frames in one buffer, and buffers queued: about 46 ms ahead.
const FRAMES: usize = 512;
const BUFFERS: usize = 4;
/// A stopped loop fades out over this many frames (no click).
const FADE: u32 = 660;
/// Close the device after this long with nothing playing.
const IDLE: Duration = Duration::from_secs(5);

/// The sounds, in the order of [`SOUNDS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Snd {
    PowerOn,
    PowerOff,
    SpinStart,
    ReelLoop,
    ReelStop,
    WinSmall,
    WinBig,
    Coin,
    ClickUp,
    ClickDown,
    Denied,
    Prompt,
    UiMove,
    UiOpen,
    UiBack,
    Peg,
    PlinkoDrop,
    PlinkoLand,
    RocketLaunch,
    RocketLoop,
    RocketBoom,
    CashOut,
    Milestone,
    Gem,
    Tile,
    WheelLoop,
    BallHop,
    Chip,
    FxNice,
    FxBig,
    FxMega,
    FxTick,
    FxThud,
    DrumRoll,
    Heartbeat,
}

macro_rules! snd {
    ($name:literal) => {
        include_bytes!(concat!("../../assets/casino/snd_", $name, ".raw"))
    };
}

static SOUNDS: [&[u8]; 35] = [
    snd!("power_on"),
    snd!("power_off"),
    snd!("spin_start"),
    snd!("reel_loop"),
    snd!("reel_stop"),
    snd!("win_small"),
    snd!("win_big"),
    snd!("coin"),
    snd!("click_up"),
    snd!("click_down"),
    snd!("denied"),
    snd!("prompt"),
    snd!("ui_move"),
    snd!("ui_open"),
    snd!("ui_back"),
    snd!("peg"),
    snd!("plinko_drop"),
    snd!("plinko_land"),
    snd!("rocket_launch"),
    snd!("rocket_loop"),
    snd!("rocket_boom"),
    snd!("cash_out"),
    snd!("milestone"),
    snd!("gem"),
    snd!("tile"),
    snd!("wheel_loop"),
    snd!("ball_hop"),
    snd!("chip"),
    snd!("fx_nice"),
    snd!("fx_big"),
    snd!("fx_mega"),
    snd!("fx_tick"),
    snd!("fx_thud"),
    snd!("drumroll"),
    snd!("heartbeat"),
];

fn frames_of(snd: usize) -> usize {
    SOUNDS[snd].len() / 2
}

fn sample(snd: usize, i: usize) -> f32 {
    let b = SOUNDS[snd];
    f32::from(i16::from_le_bytes([b[2 * i], b[2 * i + 1]])) / 32768.0
}

/// One sound playing.
#[derive(Clone, Debug)]
struct Voice {
    id: u32,
    snd: usize,
    pos: usize,
    gain: f32,
    /// -1 left .. 1 right.
    pan: f32,
    looping: bool,
    /// Frames left of a fade-out (stopping).
    fading: Option<u32>,
    /// Playback speed (1: as made; 2: an octave up), and the part of a frame between `pos` and the next.
    rate: f32,
    frac: f32,
}

enum Msg {
    Play(Voice),
    Stop(u32),
    StopAll,
    Tune(u32, f32, f32),
}

/// Mixes the playing sounds (kept apart from the device, so tests can run it).
#[derive(Default)]
pub(crate) struct Mixer {
    voices: Vec<Voice>,
}

impl Mixer {
    fn take(&mut self, m: Msg) {
        match m {
            Msg::Play(v) => self.voices.push(v),
            Msg::Stop(id) => {
                for v in self.voices.iter_mut().filter(|v| v.id == id && v.fading.is_none()) {
                    v.fading = Some(FADE);
                }
            }
            Msg::StopAll => {
                for v in self.voices.iter_mut().filter(|v| v.fading.is_none()) {
                    v.fading = Some(FADE);
                }
            }
            Msg::Tune(id, gain, rate) => {
                for v in self.voices.iter_mut().filter(|v| v.id == id) {
                    v.gain = gain;
                    v.rate = rate.clamp(0.25, 4.0);
                }
            }
        }
    }

    fn busy(&self) -> bool {
        !self.voices.is_empty()
    }

    /// Fills `out` (interleaved left, right) with the voices at `volume` (0..1).
    pub(crate) fn mix(&mut self, out: &mut [i16], volume: f32) {
        let frames = out.len() / 2;
        let mut acc = vec![0f32; frames * 2];
        for v in &mut self.voices {
            let a = (v.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
            let (gl, gr) = (a.cos() * v.gain, a.sin() * v.gain);
            let len = frames_of(v.snd);
            for f in 0..frames {
                if v.pos >= len {
                    if v.looping {
                        v.pos %= len.max(1);
                    } else {
                        break;
                    }
                }
                let mut s = sample(v.snd, v.pos);
                if v.rate != 1.0 {
                    // Between this frame and the next (the first again, for a loop).
                    let next = if v.pos + 1 < len { v.pos + 1 } else if v.looping { 0 } else { v.pos };
                    s += (sample(v.snd, next) - s) * v.frac;
                }
                if let Some(left) = v.fading.as_mut() {
                    if *left == 0 {
                        v.pos = usize::MAX;
                        v.looping = false;
                        break;
                    }
                    s *= *left as f32 / FADE as f32;
                    *left -= 1;
                }
                acc[2 * f] += s * gl;
                acc[2 * f + 1] += s * gr;
                if v.rate == 1.0 {
                    v.pos += 1;
                } else {
                    let step = v.frac + v.rate;
                    v.pos += step.floor() as usize;
                    v.frac = step.fract();
                }
            }
        }
        self.voices.retain(|v| v.looping || v.pos < frames_of(v.snd));
        for (o, x) in out.iter_mut().zip(acc) {
            *o = (soft_clip(x * volume) * 32767.0) as i16;
        }
    }
}

/// Above 0.8 the level bends gently toward 1 instead of cutting off.
fn soft_clip(x: f32) -> f32 {
    let m = x.abs();
    if m <= 0.8 { x } else { x.signum() * (0.8 + 0.2 * ((m - 0.8) / 0.2).tanh()) }
}

static QUEUE: Mutex<Vec<Msg>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
/// 0..100.
static VOLUME: AtomicU32 = AtomicU32::new(80);
static ON: AtomicBool = AtomicBool::new(true);
/// Counters for the test status: buffers the device took back done, sounds started, device opens.
pub(crate) static PLAYED: AtomicU64 = AtomicU64::new(0);
pub(crate) static STARTED: AtomicU64 = AtomicU64::new(0);
pub(crate) static OPENED: AtomicU64 = AtomicU64::new(0);
/// The last device error (0: none).
pub(crate) static ERROR: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set(on: bool, volume: u32) {
    ON.store(on, Ordering::Relaxed);
    VOLUME.store(volume.min(100), Ordering::Relaxed);
}

/// Plays `snd` once at `gain` (0..1), `pan` -1 left .. 1 right; answers its id.
pub(crate) fn play(snd: Snd, gain: f32, pan: f32) -> u32 {
    send(snd, gain, pan, false)
}

/// Plays `snd` once at `gain`, `rate` times as fast (higher and shorter).
pub(crate) fn play_at(snd: Snd, gain: f32, pan: f32, rate: f32) -> u32 {
    let id = send(snd, gain, pan, false);
    if (rate - 1.0).abs() > 1e-3 {
        push(Msg::Tune(id, gain, rate));
    }
    id
}

/// A playing sound's loudness and speed from now on.
pub(crate) fn tune(id: u32, gain: f32, rate: f32) {
    push(Msg::Tune(id, gain, rate));
}

/// Plays `snd` over and over until [`stop`].
pub(crate) fn play_loop(snd: Snd, gain: f32, pan: f32) -> u32 {
    send(snd, gain, pan, true)
}

pub(crate) fn stop(id: u32) {
    push(Msg::Stop(id));
}

pub(crate) fn stop_all() {
    push(Msg::StopAll);
}

fn send(snd: Snd, gain: f32, pan: f32, looping: bool) -> u32 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if !ON.load(Ordering::Relaxed) {
        return id;
    }
    STARTED.fetch_add(1, Ordering::Relaxed);
    push(Msg::Play(Voice { id, snd: snd as usize, pos: 0, gain, pan, looping, fading: None, rate: 1.0, frac: 0.0 }));
    id
}

fn push(m: Msg) {
    static START: Once = Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new().name("casino-sound".into()).spawn(run);
    });
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push(m);
}

#[cfg(windows)]
fn run() {
    use windows_sys::Win32::Media::Audio::{
        CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveOutClose, waveOutOpen,
        waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite,
    };
    let mut mixer = Mixer::default();
    let mut bufs: Vec<Box<[i16]>> = (0..BUFFERS).map(|_| vec![0i16; FRAMES * 2].into_boxed_slice()).collect();
    // The header type is byte-packed; this keeps each one 16-aligned, so its flags can be read as a u32.
    #[repr(C, align(16))]
    #[derive(Clone, Copy, Default)]
    struct Head(WAVEHDR);
    let mut heads: Box<[Head; BUFFERS]> = Box::new([Head::default(); BUFFERS]);
    let mut dev: Option<HWAVEOUT> = None;
    let mut quiet_since = Instant::now();
    let hsize = std::mem::size_of::<WAVEHDR>() as u32;
    loop {
        for m in std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner())) {
            mixer.take(m);
        }
        if mixer.busy() {
            quiet_since = Instant::now();
        }
        match dev {
            None if mixer.busy() => {
                let fmt = WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_PCM as u16,
                    nChannels: 2,
                    nSamplesPerSec: RATE,
                    nAvgBytesPerSec: RATE * 4,
                    nBlockAlign: 4,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                let mut h: HWAVEOUT = std::ptr::null_mut();
                // SAFETY: plain call with locals; no callback.
                let r = unsafe { waveOutOpen(&mut h, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) };
                if r != 0 {
                    ERROR.store(r, Ordering::Relaxed);
                    mixer = Mixer::default();
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                for (i, b) in bufs.iter_mut().enumerate() {
                    heads[i].0 = WAVEHDR {
                        lpData: b.as_mut_ptr().cast(),
                        dwBufferLength: (FRAMES * 4) as u32,
                        dwFlags: 0,
                        ..WAVEHDR::default()
                    };
                    // SAFETY: the header and its buffer live as long as the device (both boxed, kept here).
                    unsafe { waveOutPrepareHeader(h, &mut heads[i].0, hsize) };
                    heads[i].0.dwFlags |= WHDR_DONE; // free to fill
                }
                OPENED.fetch_add(1, Ordering::Relaxed);
                dev = Some(h);
            }
            Some(h) if !mixer.busy() && quiet_since.elapsed() >= IDLE => {
                // SAFETY: the device is ours; reset returns every buffer before unpreparing.
                unsafe {
                    waveOutReset(h);
                    for head in heads.iter_mut() {
                        waveOutUnprepareHeader(h, &mut head.0, hsize);
                    }
                    waveOutClose(h);
                }
                dev = None;
            }
            _ => {}
        }
        if let Some(h) = dev {
            let volume = VOLUME.load(Ordering::Relaxed) as f32 / 100.0;
            for i in 0..BUFFERS {
                // The device sets WHDR_DONE on its own thread: read it fresh.
                // SAFETY: an aligned read of a field of our own header.
                let flags = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(heads[i].0.dwFlags)) };
                if flags & WHDR_DONE != 0 {
                    mixer.mix(&mut bufs[i], volume);
                    heads[i].0.dwFlags &= !WHDR_DONE;
                    // SAFETY: a prepared header of ours, the device's to play.
                    unsafe { waveOutWrite(h, &mut heads[i].0, hsize) };
                    PLAYED.fetch_add(1, Ordering::Relaxed);
                }
            }
            std::thread::sleep(Duration::from_millis(4));
        } else {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

#[cfg(not(windows))]
fn run() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(snd: Snd, gain: f32, pan: f32, looping: bool) -> Voice {
        Voice { id: 1, snd: snd as usize, pos: 0, gain, pan, looping, fading: None, rate: 1.0, frac: 0.0 }
    }

    /// Writes a play session through the mixer to a WAV (`cargo test -- --ignored casino_sound_session`).
    #[test]
    #[ignore]
    fn casino_sound_session() {
        let mut m = Mixer::default();
        let mut id = 100u32;
        let mut ev: Vec<(f32, Msg)> = Vec::new();
        let mut at = |t: f32, snd: Snd, gain: f32, pan: f32, looping: bool, ev: &mut Vec<(f32, Msg)>| {
            id += 1;
            ev.push((t, Msg::Play(Voice { id, snd: snd as usize, pos: 0, gain, pan, looping, fading: None, rate: 1.0, frac: 0.0 })));
            id
        };
        at(0.0, Snd::Prompt, 0.5, 0.0, false, &mut ev);
        at(0.9, Snd::PowerOn, 0.8, 0.0, false, &mut ev);
        at(2.2, Snd::ClickUp, 0.7, 0.0, false, &mut ev);
        let spin = |t0: f32, ev: &mut Vec<(f32, Msg)>, at: &mut dyn FnMut(f32, Snd, f32, f32, bool, &mut Vec<(f32, Msg)>) -> u32| {
            at(t0, Snd::SpinStart, 0.8, 0.0, false, ev);
            for (i, pan) in [-0.55f32, 0.0, 0.55].into_iter().enumerate() {
                let l = at(t0, Snd::ReelLoop, 0.55, pan, true, ev);
                let stop = t0 + (1.0 + 0.38 * i as f32) * 0.62;
                ev.push((stop, Msg::Stop(l)));
                at(stop, Snd::ReelStop, 0.9, pan, false, ev);
            }
        };
        spin(2.8, &mut ev, &mut at);
        spin(5.8, &mut ev, &mut at);
        at(5.8 + 1.76 + 0.15, Snd::WinSmall, 0.8, 0.0, false, &mut ev);
        for k in 0..10 {
            at(5.8 + 1.91 + k as f32 * 0.1, Snd::Coin, 0.35, ((k % 3) as f32 - 1.0) * 0.3, false, &mut ev);
        }
        spin(10.0, &mut ev, &mut at);
        at(10.0 + 1.91, Snd::WinBig, 0.8, 0.0, false, &mut ev);
        for k in 0..10 {
            at(10.0 + 1.91 + k as f32 * 0.1, Snd::Coin, 0.35, ((k % 3) as f32 - 1.0) * 0.3, false, &mut ev);
        }
        at(15.5, Snd::ClickDown, 0.7, 0.0, false, &mut ev);
        at(16.0, Snd::Denied, 0.7, 0.0, false, &mut ev);
        at(17.0, Snd::PowerOff, 0.8, 0.0, false, &mut ev);
        ev.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total = (18.5 * RATE as f32) as usize;
        let mut out = vec![0i16; total * 2];
        let mut done = 0usize;
        let mut ev = ev.into_iter().peekable();
        while done < total {
            while let Some((t, _)) = ev.peek() {
                if (*t * RATE as f32) as usize <= done {
                    m.take(ev.next().unwrap().1);
                } else {
                    break;
                }
            }
            let n = FRAMES.min(total - done);
            m.mix(&mut out[done * 2..(done + n) * 2], 0.8);
            done += n;
        }
        let dir = std::env::var("CASINO_PREVIEW_DIR").unwrap_or_else(|_| ".".into());
        let mut wav = Vec::new();
        let bytes = (out.len() * 2) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&bytes.to_le_bytes());
        for s in out {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(format!("{dir}/slot_session_preview.wav"), wav).unwrap();
    }

    #[test]
    fn a_sound_at_double_speed_ends_in_half_the_time() {
        let mut m = Mixer::default();
        let mut v = voice(Snd::Peg, 0.5, 0.0, false);
        v.rate = 2.0;
        m.take(Msg::Play(v));
        let frames = frames_of(Snd::Peg as usize);
        let mut out = vec![0i16; (frames / 2 + 8) * 2];
        m.mix(&mut out, 1.0);
        assert!(!m.busy(), "done after half its frames");
        let mut m = Mixer::default();
        m.take(Msg::Play(voice(Snd::Peg, 0.5, 0.0, false)));
        m.mix(&mut out, 1.0);
        assert!(m.busy(), "at its own speed it is still playing");
    }

    #[test]
    fn sounds_are_whole() {
        for (i, s) in SOUNDS.iter().enumerate() {
            assert!(s.len() % 2 == 0 && s.len() > 2000, "sound {i}");
        }
    }

    #[test]
    fn a_sound_plays_once_and_ends() {
        let mut m = Mixer::default();
        m.take(Msg::Play(voice(Snd::Coin, 1.0, 0.0, false)));
        let mut out = vec![0i16; 2 * 44_100];
        m.mix(&mut out, 1.0);
        assert!(out.iter().any(|&s| s.abs() > 3000));
        assert!(!m.busy(), "a short sound is done after a second");
    }

    #[test]
    fn pan_left_is_left() {
        let mut m = Mixer::default();
        m.take(Msg::Play(voice(Snd::ReelStop, 1.0, -1.0, false)));
        let mut out = vec![0i16; 2 * 4096];
        m.mix(&mut out, 1.0);
        let (l, r): (i64, i64) = out.chunks(2).fold((0, 0), |(l, r), c| (l + i64::from(c[0].abs()), r + i64::from(c[1].abs())));
        assert!(l > 1000 * r.max(1) || r == 0, "l {l} r {r}");
    }

    #[test]
    fn a_loop_runs_until_stopped_and_fades() {
        let mut m = Mixer::default();
        m.take(Msg::Play(voice(Snd::ReelLoop, 1.0, 0.0, true)));
        let mut out = vec![0i16; 2 * 100_000];
        m.mix(&mut out, 1.0);
        assert!(m.busy(), "still looping after 2 s");
        m.take(Msg::Stop(1));
        let mut tail = vec![0i16; 2 * 2048];
        m.mix(&mut tail, 1.0);
        assert!(!m.busy());
        // The fade ends in silence, no step.
        assert!(tail[2 * (FADE as usize - 5)..].iter().all(|&s| s.abs() < 400));
    }

    #[test]
    fn many_loud_sounds_do_not_wrap() {
        let mut m = Mixer::default();
        for _ in 0..8 {
            m.take(Msg::Play(voice(Snd::WinBig, 1.0, 0.0, false)));
        }
        let mut out = vec![0i16; 2 * 44_100];
        m.mix(&mut out, 1.0);
        assert!(out.iter().all(|&s| s >= -32767));
        assert!(soft_clip(5.0) <= 1.0 && soft_clip(0.5) == 0.5);
    }
}
