"""Synthesises the slot machine's sounds (no samples from anywhere: all made here).

Writes victory-menu/assets/casino/snd_<name>.raw: 16-bit signed little-endian mono PCM at 44100 Hz,
and art/previews/sounds_preview.wav (every sound in a row, to listen to).
Run: python -I make_casino_sounds.py
"""
import os
import wave

import numpy as np

RATE = 44100
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "victory-menu", "assets", "casino")
PREVIEW = os.path.join(HERE, "previews")
rng = np.random.default_rng(20261217)


def t_of(sec):
    return np.arange(int(sec * RATE)) / RATE


def env(n, attack=0.004, release=0.01):
    """Click-free edges."""
    e = np.ones(n)
    a, r = max(1, int(attack * RATE)), max(1, int(release * RATE))
    e[:a] = np.linspace(0, 1, a)
    e[-r:] *= np.linspace(1, 0, r)
    return e


def decay(t, tau):
    return np.exp(-t / tau)


def lowpass(x, cutoff):
    """One-pole low-pass, run twice (12 dB/oct)."""
    a = np.exp(-2 * np.pi * cutoff / RATE)
    for _ in range(2):
        y = np.empty_like(x)
        acc = 0.0
        for i, v in enumerate(x):
            acc = (1 - a) * v + a * acc
            y[i] = acc
        x = y
    return x


def highpass(x, cutoff):
    return x - lowpass(x, cutoff)


def bell(freq, sec, tau=0.35, bright=1.0):
    """A bell-like tone: a sine with inharmonic partials that die faster."""
    t = t_of(sec)
    parts = [(1.0, 1.0, 1.0), (2.0, 0.45 * bright, 0.6), (2.76, 0.25 * bright, 0.4), (5.4, 0.12 * bright, 0.25), (8.93, 0.05 * bright, 0.15)]
    y = sum(g * np.sin(2 * np.pi * freq * m * t) * decay(t, tau * d) for m, g, d in parts)
    return y * env(len(t), 0.002, 0.02)


def reverb(x, sec=0.9, mix=0.18):
    """Convolution with a short decaying noise tail: a small room."""
    n = int(sec * RATE)
    ir = rng.standard_normal(n) * decay(t_of(sec), sec / 6)
    ir = lowpass(ir, 5000)
    ir /= np.sqrt((ir ** 2).sum())
    wet = np.convolve(x, ir)
    dry = np.concatenate([x, np.zeros(len(wet) - len(x))])
    return dry * (1 - mix) + wet * mix * 0.6


def place(out, sig, at):
    i = int(at * RATE)
    end = min(len(out), i + len(sig))
    out[i:end] += sig[: end - i]


def norm(x, peak=0.8):
    m = np.abs(x).max()
    return x * (peak / m) if m > 0 else x


def trim(x, floor=1e-4):
    idx = np.nonzero(np.abs(x) > floor)[0]
    return x[: idx[-1] + 1] if len(idx) else x


def note(n):
    """MIDI note number to Hz."""
    return 440.0 * 2 ** ((n - 69) / 12)


# ---------------------------------------------------------------- the sounds

def power_on():
    """A screen waking: a soft thump, a rising whine and a sparkle."""
    t = t_of(0.7)
    sweep = np.sin(2 * np.pi * np.cumsum(200 + 1400 * (1 - np.exp(-t / 0.12))) / RATE)
    whine = sweep * decay(t, 0.18) * 0.35
    thump = np.sin(2 * np.pi * 70 * t) * decay(t, 0.06) * 0.9
    hiss = lowpass(highpass(rng.standard_normal(len(t)), 3000), 9000) * decay(t, 0.15) * 0.08
    y = thump + whine + hiss
    place(y, bell(note(96), 0.5, 0.18, 0.6) * 0.25, 0.12)
    place(y, bell(note(103), 0.45, 0.16, 0.6) * 0.2, 0.2)
    return norm(trim(reverb(y * env(len(y)), 0.6, 0.2)), 0.7)


def power_off():
    t = t_of(0.4)
    sweep = np.sin(2 * np.pi * np.cumsum(1300 * np.exp(-t / 0.1) + 60) / RATE)
    y = sweep * decay(t, 0.12) * 0.5 + np.sin(2 * np.pi * 55 * t) * decay(t, 0.05) * 0.5
    return norm(trim(reverb(y * env(len(y)), 0.4, 0.15)), 0.6)


def spin_start():
    """A coin drop and the reels catching: a clack and a noise swell."""
    t = t_of(0.45)
    clack = lowpass(highpass(rng.standard_normal(len(t)), 1500), 7000) * decay(t, 0.012)
    body = np.sin(2 * np.pi * 160 * t) * decay(t, 0.04) * 0.6
    swell = lowpass(rng.standard_normal(len(t)), 1800) * np.sin(np.pi * np.clip(t / 0.45, 0, 1)) * 0.35
    y = clack * 0.8 + body + swell
    place(y, bell(note(91), 0.3, 0.08, 1.4) * 0.35, 0.0)
    return norm(trim(reverb(y * env(len(y)), 0.4, 0.12)), 0.7)


def reel_loop():
    """The reel turning: soft ticks of symbols passing over a whirr; loops seamlessly (1.0 s)."""
    sec = 1.0
    n = int(sec * RATE)
    t = t_of(sec)
    y = lowpass(rng.standard_normal(n), 700) * 0.18
    y *= 1 + 0.15 * np.sin(2 * np.pi * 9 * t)
    tick_n = int(0.012 * RATE)
    tt = t_of(0.012)
    for k in range(20):
        tick = lowpass(highpass(rng.standard_normal(tick_n), 900), 4500) * decay(tt, 0.003) * 0.6
        tick += np.sin(2 * np.pi * 1400 * tt) * decay(tt, 0.0025) * 0.3
        place(y, tick, k / 20)
    # Seamless: cross-fade the end into the start.
    f = int(0.02 * RATE)
    y[:f] = y[:f] * np.linspace(0, 1, f) + y[-f:] * np.linspace(1, 0, f)
    y = y[:-f]
    return norm(y, 0.45)


def reel_stop():
    """A reel landing: a solid thunk with a short metallic ring."""
    t = t_of(0.35)
    thunk = np.sin(2 * np.pi * (140 + 80 * decay(t, 0.01)) * t) * decay(t, 0.05) * 0.7
    thunk += np.sin(2 * np.pi * 420 * t) * decay(t, 0.025) * 0.5 + np.sin(2 * np.pi * 730 * t) * decay(t, 0.015) * 0.25
    click = lowpass(highpass(rng.standard_normal(len(t)), 1500), 6000) * decay(t, 0.004) * 0.6
    ring = np.sin(2 * np.pi * 1250 * t) * decay(t, 0.06) * 0.12 + np.sin(2 * np.pi * 2130 * t) * decay(t, 0.04) * 0.06
    y = thunk + click + ring
    return norm(trim(reverb(y * env(len(y)), 0.35, 0.12)), 0.8)


def win_small():
    """A bright rising arpeggio."""
    y = np.zeros(int(1.3 * RATE))
    for i, n in enumerate([72, 76, 79, 84]):
        place(y, bell(note(n), 0.9, 0.3), i * 0.09)
    place(y, bell(note(88), 0.9, 0.35) * 0.6, 0.36)
    return norm(trim(reverb(y, 0.9, 0.22)), 0.75)


def coin():
    """One coin: two close high pings."""
    y = bell(note(100) * rng.uniform(0.97, 1.03), 0.25, 0.05, 1.2) * 0.6
    place(y, bell(note(103), 0.2, 0.04, 1.2) * 0.4, 0.03)
    return norm(trim(y), 0.5)


def win_big():
    """A short fanfare: two arpeggios, a held chord, and a shower of coins."""
    y = np.zeros(int(3.0 * RATE))
    seq = [72, 76, 79, 84, 76, 79, 84, 88]
    for i, n in enumerate(seq):
        place(y, bell(note(n), 0.8, 0.25), i * 0.085)
    t = t_of(1.6)
    chord = sum(np.sin(2 * np.pi * note(n) * t) + 0.3 * np.sin(4 * np.pi * note(n) * t) for n in [72, 76, 79, 84])
    chord *= decay(t, 0.6) * (1 + 0.08 * np.sin(2 * np.pi * 5.5 * t)) * env(len(t), 0.03, 0.3) * 0.18
    place(y, chord, 0.7)
    for _ in range(26):
        at = rng.uniform(0.7, 2.3)
        place(y, bell(note(rng.integers(96, 108)), 0.2, 0.04, 1.3) * rng.uniform(0.08, 0.2), at)
    return norm(trim(reverb(y, 1.2, 0.25)), 0.8)


def click(up=True):
    t = t_of(0.08)
    f = 1800 if up else 1300
    y = np.sin(2 * np.pi * f * t) * decay(t, 0.012) * 0.6 + highpass(rng.standard_normal(len(t)), 3000) * decay(t, 0.003) * 0.3
    return norm(trim(y * env(len(y), 0.001, 0.01)), 0.45)


def denied():
    """Not enough cash, or the bet is at its end: a soft low double buzz."""
    y = np.zeros(int(0.35 * RATE))
    t = t_of(0.12)
    tone = (np.sign(np.sin(2 * np.pi * 220 * t)) * 0.35 + np.sin(2 * np.pi * 220 * t)) * env(len(t), 0.003, 0.03)
    tone = lowpass(tone, 1800)
    place(y, tone, 0.0)
    place(y, tone, 0.15)
    return norm(trim(y), 0.35)


def prompt():
    """The help box appearing: a soft pop."""
    t = t_of(0.15)
    y = np.sin(2 * np.pi * (900 + 500 * decay(t, 0.02)) * t) * decay(t, 0.03)
    return norm(trim(y * env(len(y), 0.002, 0.02)), 0.35)


# ---------------------------------------------------------------- ScamDuel (the phone app)

def seamless(y, fade=0.03):
    f = int(fade * RATE)
    y = y.copy()
    y[:f] = y[:f] * np.linspace(0, 1, f) + y[-f:] * np.linspace(1, 0, f)
    return y[:-f]


def ui_move():
    """The selection moving: a tiny glassy tick."""
    t = t_of(0.06)
    y = np.sin(2 * np.pi * 2600 * t) * decay(t, 0.008) + np.sin(2 * np.pi * 5200 * t) * decay(t, 0.004) * 0.3
    return norm(trim(y * env(len(y), 0.001, 0.008)), 0.35)


def blip(n1, n2, gap=0.055):
    y = np.zeros(int(0.3 * RATE))
    for i, n in enumerate((n1, n2)):
        t = t_of(0.12)
        tone = (np.sin(2 * np.pi * note(n) * t) + 0.25 * np.sin(4 * np.pi * note(n) * t)) * decay(t, 0.04)
        place(y, tone * env(len(t), 0.002, 0.02), i * gap)
    return norm(trim(reverb(y, 0.3, 0.12)), 0.45)


def peg():
    """A ball touching a peg: a small glassy plink (played at many pitches)."""
    t = t_of(0.18)
    y = bell(note(91), 0.18, 0.05, 1.3) * 0.7
    y += lowpass(highpass(rng.standard_normal(len(t)), 2500), 9000) * decay(t, 0.002) * 0.25
    return norm(trim(y * env(len(y), 0.001, 0.02)), 0.5)


def plinko_drop():
    """The ball let go: a soft pop and a short fall."""
    t = t_of(0.25)
    pop = np.sin(2 * np.pi * (500 + 900 * decay(t, 0.015)) * t) * decay(t, 0.04)
    air = lowpass(rng.standard_normal(len(t)), 2500) * decay(t, 0.08) * 0.15
    return norm(trim((pop + air) * env(len(t), 0.002, 0.03)), 0.45)


def plinko_land():
    """The ball in its bucket: a hollow wooden knock and a small chime."""
    t = t_of(0.5)
    knock = np.sin(2 * np.pi * (220 + 120 * decay(t, 0.008)) * t) * decay(t, 0.05)
    knock += np.sin(2 * np.pi * 560 * t) * decay(t, 0.02) * 0.4
    y = knock + lowpass(highpass(rng.standard_normal(len(t)), 800), 5000) * decay(t, 0.004) * 0.4
    place(y, bell(note(84), 0.4, 0.12, 0.8) * 0.3, 0.02)
    return norm(trim(reverb(y * env(len(y)), 0.4, 0.15)), 0.6)


def rocket_launch():
    """Ignition: a crackle, a deep thump and a roaring swell."""
    t = t_of(1.6)
    roar = lowpass(rng.standard_normal(len(t)), 900) * np.clip(t / 0.35, 0, 1) * decay(np.maximum(t - 0.5, 0), 0.5)
    thump = np.sin(2 * np.pi * (45 + 40 * decay(t, 0.05)) * t) * decay(t, 0.25)
    crackle = highpass(rng.standard_normal(len(t)), 2500) * (rng.random(len(t)) < 0.02) * decay(t, 0.3) * 1.5
    whoosh = lowpass(highpass(rng.standard_normal(len(t)), 600), 3500) * np.sin(np.pi * np.clip(t / 1.2, 0, 1)) * 0.35
    y = roar * 0.9 + thump * 0.9 + crackle * 0.3 + whoosh
    return norm(trim(reverb(y * env(len(y), 0.005, 0.3), 0.8, 0.2)), 0.75)


def rocket_loop():
    """The engine burning: a steady rumble with flutter; loops seamlessly (played faster as it climbs)."""
    sec = 1.5
    t = t_of(sec + 0.03)
    n = len(t)
    rumble = lowpass(rng.standard_normal(n), 380) * 2.2
    hiss = lowpass(highpass(rng.standard_normal(n), 1500), 5000) * 0.18
    flutter = 1 + 0.25 * np.sin(2 * np.pi * 14 * t) * np.sin(2 * np.pi * 0.9 * t)
    tone = np.sin(2 * np.pi * 62 * t) * 0.25
    return norm(seamless((rumble + hiss + tone) * flutter), 0.5)


def rocket_boom():
    """The crash: a big low blast and falling debris."""
    t = t_of(2.2)
    blast = rng.standard_normal(len(t)) * decay(t, 0.35)
    low = lowpass(blast, 300) * 3.0
    mid = lowpass(highpass(blast, 300), 2500) * decay(t, 0.12) * 1.2
    sub = np.sin(2 * np.pi * (38 + 50 * decay(t, 0.08)) * t) * decay(t, 0.4) * 0.9
    debris = np.zeros(len(t))
    for _ in range(30):
        at = rng.uniform(0.15, 1.6)
        dt = t_of(0.03)
        place(debris, highpass(rng.standard_normal(len(dt)), 2000) * decay(dt, 0.006) * rng.uniform(0.1, 0.4) * np.exp(-at), at)
    y = low + mid + sub + debris
    return norm(trim(reverb(y * env(len(y), 0.002, 0.4), 1.2, 0.25)), 0.85)


def cash_out():
    """Taking the money: a register's ka-ching."""
    y = np.zeros(int(1.1 * RATE))
    t = t_of(0.06)
    ka = lowpass(highpass(rng.standard_normal(len(t)), 1200), 6000) * decay(t, 0.01)
    place(y, ka * 0.8, 0.0)
    place(y, bell(note(96), 0.9, 0.3, 1.4) * 0.7, 0.07)
    place(y, bell(note(100), 0.9, 0.28, 1.4) * 0.5, 0.09)
    for k in range(5):
        place(y, bell(note(103 + (k % 3) * 2), 0.2, 0.04, 1.2) * 0.15, 0.2 + k * 0.06)
    return norm(trim(reverb(y, 0.8, 0.2)), 0.7)


def milestone():
    """The multiplier passing a whole number: one bright ping."""
    return norm(trim(reverb(bell(note(88), 0.5, 0.12, 1.0), 0.4, 0.15)), 0.45)


def gem():
    """A safe tile: a sparkling chord."""
    y = np.zeros(int(0.9 * RATE))
    for i, n in enumerate([84, 88, 91, 96]):
        place(y, bell(note(n), 0.6, 0.15, 1.2) * (0.8 - i * 0.12), i * 0.03)
    return norm(trim(reverb(y, 0.7, 0.2)), 0.55)


def tile():
    """Pressing a tile: a soft tap."""
    t = t_of(0.08)
    y = np.sin(2 * np.pi * (700 + 300 * decay(t, 0.01)) * t) * decay(t, 0.015)
    y += lowpass(rng.standard_normal(len(t)), 3000) * decay(t, 0.004) * 0.3
    return norm(trim(y * env(len(y), 0.001, 0.01)), 0.4)


def wheel_loop():
    """A ball rolling round a wheel: a rumbling whirr with a slow swirl; loops seamlessly."""
    sec = 1.2
    t = t_of(sec + 0.03)
    n = len(t)
    roll = lowpass(rng.standard_normal(n), 1100) * (1 + 0.35 * np.sin(2 * np.pi * (1 / sec) * 3 * t))
    rattle = lowpass(highpass(rng.standard_normal(n), 2000), 6000) * 0.12 * (1 + np.sin(2 * np.pi * 23 * t))
    return norm(seamless(roll + rattle), 0.45)


def ball_hop():
    """The ball hitting a fret: a hard little clack."""
    t = t_of(0.1)
    y = lowpass(highpass(rng.standard_normal(len(t)), 1800), 8000) * decay(t, 0.006)
    y += np.sin(2 * np.pi * 2300 * t) * decay(t, 0.01) * 0.5
    return norm(trim(y * env(len(y), 0.0005, 0.01)), 0.5)


def chip():
    """A chip put down: two clay clacks."""
    y = np.zeros(int(0.18 * RATE))
    for at, g in ((0.0, 1.0), (0.045, 0.6)):
        t = t_of(0.06)
        c = lowpass(highpass(rng.standard_normal(len(t)), 1500), 7000) * decay(t, 0.005)
        c += np.sin(2 * np.pi * 1700 * t) * decay(t, 0.008) * 0.4
        place(y, c * g, at)
    return norm(trim(y), 0.45)


# ---------------------------------------------------------------- the win/loss effects (scamduel_fx)

def fx_nice():
    """A Nice Win: a quick rising three-note jingle and a sparkle."""
    y = np.zeros(int(1.4 * RATE))
    for i, n in enumerate([79, 84, 88]):
        place(y, bell(note(n), 0.8, 0.28, 1.1) * (0.8 + 0.1 * i), i * 0.075)
    for k in range(6):
        place(y, bell(note(rng.integers(98, 106)), 0.2, 0.04, 1.3) * 0.12, 0.25 + k * 0.05)
    return norm(trim(reverb(y, 0.9, 0.22)), 0.7)


def fx_big():
    """BIG WIN: a brass-like stab, a climbing run and a held major chord."""
    y = np.zeros(int(3.2 * RATE))
    t = t_of(0.5)
    stab = sum((np.sign(np.sin(2 * np.pi * note(n) * t)) * 0.25 + np.sin(2 * np.pi * note(n) * t)) for n in [60, 64, 67, 72])
    place(y, lowpass(stab * decay(t, 0.18) * env(len(t), 0.01, 0.05), 3500) * 0.35, 0.0)
    for i, n in enumerate([72, 74, 76, 79, 81, 84, 86, 88, 91]):
        place(y, bell(note(n), 0.7, 0.22, 1.1) * 0.7, 0.12 + i * 0.06)
    t = t_of(2.0)
    chord = sum(np.sin(2 * np.pi * note(n) * t) + 0.35 * np.sin(4 * np.pi * note(n) * t) for n in [72, 76, 79, 84, 88])
    chord *= decay(t, 0.8) * (1 + 0.1 * np.sin(2 * np.pi * 6 * t)) * env(len(t), 0.02, 0.4) * 0.16
    place(y, chord, 0.7)
    for _ in range(30):
        place(y, bell(note(rng.integers(96, 110)), 0.2, 0.04, 1.3) * rng.uniform(0.06, 0.16), rng.uniform(0.7, 2.6))
    return norm(trim(reverb(y, 1.3, 0.28)), 0.85)


def fx_mega():
    """MEGA WIN: a drum hit, a key change up through two fanfares, a long shimmering chord."""
    y = np.zeros(int(5.0 * RATE))
    t = t_of(0.6)
    boom = np.sin(2 * np.pi * (55 + 60 * decay(t, 0.05)) * t) * decay(t, 0.25)
    place(y, boom * 0.9, 0.0)
    for k, base in enumerate([72, 77, 79]):
        for i, n in enumerate([0, 4, 7, 12]):
            place(y, bell(note(base + n), 0.7, 0.22, 1.1) * 0.65, 0.1 + k * 0.42 + i * 0.07)
    t = t_of(3.2)
    chord = sum(np.sin(2 * np.pi * note(n) * t) + 0.35 * np.sin(4 * np.pi * note(n) * t) for n in [79, 83, 86, 91, 95])
    chord *= decay(t, 1.3) * (1 + 0.12 * np.sin(2 * np.pi * 6 * t)) * env(len(t), 0.02, 0.6) * 0.15
    place(y, chord, 1.35)
    for _ in range(70):
        place(y, bell(note(rng.integers(96, 112)), 0.2, 0.04, 1.3) * rng.uniform(0.05, 0.15), rng.uniform(1.2, 4.3))
    return norm(trim(reverb(y, 1.5, 0.3)), 0.9)


def fx_tick():
    """One tick of a win counting up (played faster and faster, higher and higher)."""
    t = t_of(0.05)
    y = np.sin(2 * np.pi * 2600 * t) * decay(t, 0.006) + highpass(rng.standard_normal(len(t)), 4000) * decay(t, 0.002) * 0.4
    return norm(trim(y * env(len(y), 0.0005, 0.008)), 0.35)


def fx_thud():
    """A loss: a muted, dull low thud (nothing to remember)."""
    t = t_of(0.3)
    y = np.sin(2 * np.pi * (90 + 40 * decay(t, 0.03)) * t) * decay(t, 0.07)
    y += lowpass(rng.standard_normal(len(t)), 400) * decay(t, 0.02) * 0.3
    return norm(trim(lowpass(y * env(len(y), 0.002, 0.05), 900)), 0.4)


def drumroll():
    """The last reel's suspense: a snare roll that loops seamlessly."""
    sec = 0.6
    t = t_of(sec + 0.03)
    y = np.zeros(len(t))
    hits = int(sec * 28)
    for k in range(hits):
        h = t_of(0.04)
        s = lowpass(highpass(rng.standard_normal(len(h)), 900), 7000) * decay(h, 0.012) * (0.7 + 0.3 * (k % 2))
        s += np.sin(2 * np.pi * 190 * h) * decay(h, 0.015) * 0.4
        place(y, s, k / 28)
    return norm(seamless(y), 0.45)


def heartbeat():
    """One heartbeat (lub-dub) for the rocket's climb; played faster as it climbs."""
    y = np.zeros(int(0.45 * RATE))
    for at, f, g in ((0.0, 55, 1.0), (0.16, 48, 0.7)):
        t = t_of(0.18)
        place(y, np.sin(2 * np.pi * (f + 25 * decay(t, 0.02)) * t) * decay(t, 0.05) * g, at)
    return norm(trim(lowpass(y, 300)), 0.6)


SOUNDS = [
    ("power_on", power_on), ("power_off", power_off), ("spin_start", spin_start), ("reel_loop", reel_loop),
    ("reel_stop", reel_stop), ("win_small", win_small), ("win_big", win_big), ("coin", coin),
    ("click_up", lambda: click(True)), ("click_down", lambda: click(False)), ("denied", denied), ("prompt", prompt),
    ("ui_move", ui_move), ("ui_open", lambda: blip(84, 91)), ("ui_back", lambda: blip(88, 81)),
    ("peg", peg), ("plinko_drop", plinko_drop), ("plinko_land", plinko_land),
    ("rocket_launch", rocket_launch), ("rocket_loop", rocket_loop), ("rocket_boom", rocket_boom),
    ("cash_out", cash_out), ("milestone", milestone), ("gem", gem), ("tile", tile),
    ("wheel_loop", wheel_loop), ("ball_hop", ball_hop), ("chip", chip),
    ("fx_nice", fx_nice), ("fx_big", fx_big), ("fx_mega", fx_mega), ("fx_tick", fx_tick), ("fx_thud", fx_thud),
    ("drumroll", drumroll), ("heartbeat", heartbeat),
]


def to_i16(x):
    return (np.clip(x, -1, 1) * 32767).astype("<i2")


def main():
    os.makedirs(OUT, exist_ok=True)
    os.makedirs(PREVIEW, exist_ok=True)
    all_ = []
    for name, f in SOUNDS:
        x = f()
        with open(os.path.join(OUT, f"snd_{name}.raw"), "wb") as fh:
            fh.write(to_i16(x).tobytes())
        print(f"{name:11s} {len(x) / RATE:5.2f} s  peak {np.abs(x).max():.2f}")
        all_ += [x, np.zeros(int(0.35 * RATE))]
    with wave.open(os.path.join(PREVIEW, "sounds_preview.wav"), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(to_i16(np.concatenate(all_)).tobytes())


if __name__ == "__main__":
    main()
