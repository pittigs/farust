#!/usr/bin/env python3
"""
Phase 128 original faction audio synthesiser (Verdant Bloom, Rustborn Salvage Fleets, The Lattice).

Generates 100 % original, deterministic 48 kHz 16-bit PCM mono WAV files directly under
`content/farust-content/factions/<faction>/audio/{announcer,voice,music,weapons,movement}/`.
Follows the sonic direction in docs/ART_STYLE.md (§2.12 Bloom, §3.12 Rustborn, §4.12 Lattice).

Zero external recordings, zero third-party samples, zero FA audio reused.
Python 3 + numpy only. Licence of outputs: CC-BY-SA-4.0 (see ../../CREDITS.toml).
"""

import hashlib
import math
import os
import struct
import sys

import numpy as np

SR = 48000
HERE = os.path.dirname(os.path.abspath(__file__))
PKG = os.path.abspath(os.path.join(HERE, "..", ".."))

# Every AnnouncerEvent::slug() from src/audio_play.rs (16 events).
ANNOUNCER_EVENTS = [
    ("strategic_launch_detected", "urgent", [0, 7, 1, 8]),
    ("enemy_nuke_inbound", "urgent", [1, 8, 0, 7]),
    ("commander_under_attack", "urgent", [7, 5, 3, 0]),
    ("experimental_detected", "urgent", [0, 6, 12]),
    ("strategic_missile_destroyed", "relief", [0, 4, 7]),
    ("base_under_attack", "alert", [5, 3, 0]),
    ("structure_lost", "alert", [3, 0, -2]),
    ("shield_down", "alert", [7, 3, -1]),
    ("energy_storage_empty", "econ_bad", [4, 1, -2]),
    ("mass_storage_empty", "econ_bad", [2, 0, -3]),
    ("energy_storage_low", "econ_warn", [4, 2]),
    ("mass_storage_low", "econ_warn", [2, 0]),
    ("unit_cap_reached", "info", [0, 5, 5]),
    ("transport_full", "info", [0, 4, 7]),
    ("mass_storage_full", "econ_full", [0, 2, 7]),
    ("energy_storage_full", "econ_full", [2, 4, 9]),
]

# FA select_category() classes (11) + order acknowledgement kinds (5).
SELECT_CATEGORIES = [
    ("commander", -5, 0.52),
    ("factory", -3, 0.44),
    ("resource", -1, 0.40),
    ("gun", 2, 0.36),
    ("radar", 6, 0.38),
    ("structure", -2, 0.40),
    ("vehicle", 0, 0.38),
    ("bot", -4, 0.44),
    ("tank", -2, 0.40),
    ("air", 7, 0.36),
    ("naval", -6, 0.46),
]

ACK_KINDS = [
    ("move", [0, 3], 0.36),
    ("attack", [2, 7, 5], 0.42),
    ("build", [0, 4, 2], 0.40),
    ("stop", [3, 0], 0.32),
    ("ability", [0, 5, 9], 0.44),
]

# Vowel formant targets (F1, F2, F3 in Hz) for calm procedural vocal-tract motifs.
VOWELS = {
    "a": (720.0, 1180.0, 2550.0),
    "e": (500.0, 1850.0, 2550.0),
    "i": (320.0, 2250.0, 2950.0),
    "o": (480.0, 920.0, 2450.0),
    "u": (340.0, 780.0, 2350.0),
}
VOWEL_ORDER = ["a", "e", "i", "o", "u"]


def rng_for(tag: str) -> np.random.Generator:
    digest = hashlib.sha256(tag.encode("utf-8")).digest()
    seed = int.from_bytes(digest[:8], "little")
    return np.random.default_rng(seed)


def semi(base_hz: float, semitones: float) -> float:
    return base_hz * (2.0 ** (semitones / 12.0))


def biquad_bandpass(x: np.ndarray, f0: float, q: float) -> np.ndarray:
    """Zero-dependency FFT-domain resonant bandpass (fast, clean, deterministic)."""
    n = len(x)
    if n == 0:
        return x
    freqs = np.fft.rfftfreq(n, 1.0 / SR)
    bw = max(f0 / max(q, 0.5), 15.0)
    # Smooth second-order resonant transfer magnitude
    num = (freqs * bw)
    den_re = f0 * f0 - freqs * freqs
    den_im = freqs * bw
    H = num / np.sqrt(den_re * den_re + den_im * den_im + 1e-12)
    X = np.fft.rfft(x)
    return np.fft.irfft(X * H, n=n)


def bandpass_range(x: np.ndarray, lo_hz: float, hi_hz: float) -> np.ndarray:
    """Smooth frequency-domain bandpass (used for Rustborn 300 Hz - 3.4 kHz radio)."""
    n = len(x)
    if n == 0:
        return x
    freqs = np.fft.rfftfreq(n, 1.0 / SR)
    hp = 1.0 / np.sqrt(1.0 + (lo_hz / np.maximum(freqs, 1.0)) ** 6)
    lp = 1.0 / np.sqrt(1.0 + (freqs / hi_hz) ** 6)
    hp[0] = 0.0
    return np.fft.irfft(np.fft.rfft(x) * hp * lp, n=n)


def lowpass(x: np.ndarray, cutoff_hz: float, order: int = 4) -> np.ndarray:
    n = len(x)
    if n == 0:
        return x
    freqs = np.fft.rfftfreq(n, 1.0 / SR)
    H = 1.0 / np.sqrt(1.0 + (freqs / cutoff_hz) ** (2 * order))
    return np.fft.irfft(np.fft.rfft(x) * H, n=n)


def apply_env(x: np.ndarray, atk_s: float = 0.012, rel_s: float = 0.04) -> np.ndarray:
    n = len(x)
    env = np.ones(n, dtype=np.float64)
    na = min(int(atk_s * SR), n // 2)
    nr = min(int(rel_s * SR), n // 2)
    if na > 1:
        env[:na] = 0.5 * (1.0 - np.cos(np.pi * np.linspace(0.0, 1.0, na)))
    if nr > 1:
        env[-nr:] = 0.5 * (1.0 + np.cos(np.pi * np.linspace(0.0, 1.0, nr)))
    return x * env


def greenhouse_reverb(x: np.ndarray, mix: float = 0.24) -> np.ndarray:
    """Subtle early-reflection greenhouse ambience for Verdant Bloom."""
    taps = [(0.023, 0.38), (0.041, 0.28), (0.067, 0.21), (0.099, 0.14), (0.142, 0.09)]
    pad = int(0.18 * SR)
    out = np.zeros(len(x) + pad, dtype=np.float64)
    out[: len(x)] += x
    wet = np.zeros_like(out)
    for delay_s, gain in taps:
        d = int(delay_s * SR)
        wet[d : d + len(x)] += x * gain
    wet = lowpass(wet, 3200.0, order=2)
    return apply_env(out + mix * wet, 0.004, 0.05)


def synth_formant_syllable(
    f0_start: float,
    f0_end: float,
    dur: float,
    vowel: str,
    breath: float,
    rng: np.random.Generator,
    chorus: bool = False,
) -> np.ndarray:
    """Synthesises a warm, natural vocal-tract formant syllable (never harsh buzzer)."""
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    # Smooth pitch contour with subtle natural vibrato
    f0 = f0_start + (f0_end - f0_start) * (0.5 - 0.5 * np.cos(np.pi * t / max(dur, 1e-4)))
    vib = 1.0 + 0.006 * np.sin(2.0 * np.pi * 5.2 * t)
    phase = 2.0 * np.pi * np.cumsum(f0 * vib) / SR

    # Soft glottal-like harmonic source (rolled-off sawtooth, warm spectral slope)
    src = np.zeros(n, dtype=np.float64)
    for k in range(1, 14):
        src += (1.0 / (k ** 1.35)) * np.sin(k * phase)
    if chorus:
        for detune, weight in ((1.0045, 0.45), (0.9955, 0.45), (1.498, 0.22)):
            p2 = phase * detune
            for k in range(1, 9):
                src += weight * (1.0 / (k ** 1.4)) * np.sin(k * p2)
    if breath > 0.0:
        src += breath * rng.standard_normal(n)

    f1, f2, f3 = VOWELS[vowel]
    y = (
        1.00 * biquad_bandpass(src, f1, 6.5)
        + 0.65 * biquad_bandpass(src, f2, 9.0)
        + 0.28 * biquad_bandpass(src, f3, 12.0)
    )
    # Syllable amplitude envelope
    env = np.sin(np.pi * (t / max(dur, 1e-4))) ** 0.65
    return y * env


def synth_marimba_note(freq: float, dur: float, amp: float = 1.0) -> np.ndarray:
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    y = (
        np.sin(2.0 * np.pi * freq * t) * np.exp(-t * 8.5)
        + 0.22 * np.sin(2.0 * np.pi * (freq * 3.98) * t) * np.exp(-t * 24.0)
        + 0.07 * np.sin(2.0 * np.pi * (freq * 9.2) * t) * np.exp(-t * 45.0)
    )
    return apply_env(y * amp, 0.002, 0.02)


def synth_cello_note(freq: float, dur: float, amp: float = 1.0) -> np.ndarray:
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    vib = 1.0 + 0.005 * np.sin(2.0 * np.pi * 4.8 * t) * np.minimum(t / 0.35, 1.0)
    ph = 2.0 * np.pi * np.cumsum(np.full(n, freq) * vib) / SR
    y = np.zeros(n, dtype=np.float64)
    for k, w in ((1, 1.0), (2, 0.62), (3, 0.38), (4, 0.22), (5, 0.14), (6, 0.08)):
        y += w * np.sin(k * ph)
    y = lowpass(y, freq * 5.2, order=2)
    return apply_env(y * amp, 0.12, 0.25)


def synth_girder_hit(freq: float, dur: float, rng: np.random.Generator, amp: float = 1.0) -> np.ndarray:
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    # Inharmonic steel bar modes + crisp strike transient
    ratios = [1.0, 2.756, 5.404, 8.933]
    decays = [4.5, 9.0, 16.0, 28.0]
    y = np.zeros(n, dtype=np.float64)
    for r, d in zip(ratios, decays):
        y += (1.0 / (r ** 0.7)) * np.sin(2.0 * np.pi * freq * r * t) * np.exp(-t * d)
    strike = bandpass_range(rng.standard_normal(n), 800.0, 6000.0) * np.exp(-t * 95.0)
    return apply_env((y + 0.65 * strike) * amp, 0.001, 0.03)


def synth_baritone_bass(freq: float, dur: float, amp: float = 1.0) -> np.ndarray:
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    ph = 2.0 * np.pi * freq * t
    raw = np.sin(ph) + 0.55 * np.sin(2.0 * ph) + 0.32 * np.sin(3.0 * ph) + 0.18 * np.sin(4.0 * ph)
    grit = np.tanh(raw * 1.9)
    y = lowpass(grit, 780.0, order=3)
    return apply_env(y * amp, 0.025, 0.12)


def synth_glass_chime(freq: float, dur: float, amp: float = 1.0) -> np.ndarray:
    n = max(int(dur * SR), 64)
    t = np.linspace(0.0, dur, n, endpoint=False)
    # Pure harmonic crystal / glass harp with gentle FM shimmer
    mod = 0.28 * np.sin(2.0 * np.pi * (freq * 2.0) * t) * np.exp(-t * 6.0)
    y = (
        np.sin(2.0 * np.pi * freq * t + mod) * np.exp(-t * 3.8)
        + 0.35 * np.sin(2.0 * np.pi * (freq * 2.0) * t) * np.exp(-t * 6.5)
        + 0.16 * np.sin(2.0 * np.pi * (freq * 3.0) * t) * np.exp(-t * 11.0)
    )
    return apply_env(y * amp, 0.003, 0.04)


def synth_radio_squelch(rng: np.random.Generator, opening: bool) -> np.ndarray:
    dur = 0.042 if opening else 0.055
    n = int(dur * SR)
    t = np.linspace(0.0, dur, n, endpoint=False)
    noise = bandpass_range(rng.standard_normal(n), 900.0, 3200.0)
    if opening:
        tone = np.sin(2.0 * np.pi * (1420.0 + 480.0 * t / dur) * t) * 0.35
        env = np.exp(-t * 55.0)
    else:
        tone = np.sin(2.0 * np.pi * (1180.0 - 420.0 * t / dur) * t) * 0.25
        env = np.exp(-t * 42.0)
    return (0.45 * noise + tone) * env


def mix_at(buf: np.ndarray, clip: np.ndarray, start_s: float, gain: float = 1.0) -> None:
    i0 = max(int(start_s * SR), 0)
    if i0 >= len(buf):
        return
    n = min(len(clip), len(buf) - i0)
    buf[i0 : i0 + n] += clip[:n] * gain


def normalize_and_write_wav(path: str, samples: np.ndarray, target_peak: float = 0.53) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    x = np.asarray(samples, dtype=np.float64)
    # Remove DC offset
    if len(x) > 0:
        x = x - np.mean(x)
    peak = float(np.max(np.abs(x))) if len(x) else 0.0
    if peak > 1e-9:
        x = x * (target_peak / peak)
    x = np.clip(x, -0.95, 0.95)
    pcm = np.round(x * 32767.0).astype("<i2")
    raw = pcm.tobytes()
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + len(raw),
        b"WAVE",
        b"fmt ",
        16,
        1,  # PCM
        1,  # mono
        SR,
        SR * 2,
        2,
        16,
        b"data",
        len(raw),
    )
    with open(path, "wb") as f:
        f.write(header)
        f.write(raw)


# ---------------------------------------------------------------------------
# Per-faction announcer & unit voice sets
# ---------------------------------------------------------------------------

def build_announcer_cue(faction: str, slug: str, mood: str, intervals: list[int]) -> np.ndarray:
    rng = rng_for(f"{faction}:announcer:{slug}")
    n_syl = len(intervals)
    syl_dur = 0.16 if mood == "urgent" else 0.19
    gap = 0.035 if mood == "urgent" else 0.045
    lead = 0.14
    total_s = lead + n_syl * (syl_dur + gap) + 0.18
    buf = np.zeros(int(total_s * SR), dtype=np.float64)

    if faction == "bloom":
        # Warm field-biologist formant voice + hollow wooden marimba prefix + greenhouse reverb
        base_f0 = 188.0
        chime_hz = 392.0 if mood != "urgent" else 311.1
        mix_at(buf, synth_marimba_note(chime_hz, 0.22, 0.65), 0.0, 1.0)
        if mood in ("urgent", "alert"):
            mix_at(buf, synth_marimba_note(semi(chime_hz, -1 if mood == "urgent" else -5), 0.20, 0.55), 0.08, 1.0)
        for idx, st in enumerate(intervals):
            v = VOWEL_ORDER[(idx + len(slug)) % len(VOWEL_ORDER)]
            f0 = semi(base_f0, st * 0.45)
            f1 = semi(f0, -1.5 if idx == n_syl - 1 else 0.8)
            syl = synth_formant_syllable(f0, f1, syl_dur, v, breath=0.05, rng=rng, chorus=False)
            mix_at(buf, syl, lead + idx * (syl_dur + gap), 0.85)
        return greenhouse_reverb(buf, mix=0.22)

    if faction == "rustborn":
        # Dry salvage-foreman radio, bandpassed 300 Hz - 3.4 kHz with PTT squelch clicks
        base_f0 = 142.0
        mix_at(buf, synth_radio_squelch(rng, opening=True), 0.0, 0.85)
        if mood == "urgent":
            # Industrial double klaxon beep inside radio band
            t_k = np.linspace(0.0, 0.11, int(0.11 * SR), endpoint=False)
            klax = apply_env(np.tanh(2.2 * np.sin(2.0 * np.pi * 640.0 * t_k)), 0.005, 0.015)
            mix_at(buf, klax, 0.035, 0.45)
        elif mood == "alert":
            mix_at(buf, synth_girder_hit(420.0, 0.14, rng, 0.55), 0.035, 1.0)
        for idx, st in enumerate(intervals):
            v = VOWEL_ORDER[(idx * 2 + len(slug)) % len(VOWEL_ORDER)]
            f0 = semi(base_f0, st * 0.35)
            f1 = semi(f0, -1.2 if idx == n_syl - 1 else 0.4)
            syl = synth_formant_syllable(f0, f1, syl_dur * 0.92, v, breath=0.09, rng=rng, chorus=False)
            mix_at(buf, syl, lead + idx * (syl_dur + gap), 0.92)
        buf = bandpass_range(buf, 300.0, 3400.0)
        buf = np.tanh(buf * 1.45)
        end_t = max(total_s - 0.075, lead + 0.1)
        mix_at(buf, synth_radio_squelch(rng, opening=False), end_t, 0.70)
        return apply_env(buf, 0.003, 0.025)

    # Lattice: calm layered synthetic chorus + crystalline telemetry ping
    base_f0 = 264.0
    ping_hz = 1174.66 if mood != "urgent" else 1396.91
    mix_at(buf, synth_glass_chime(ping_hz, 0.24, 0.55), 0.0, 1.0)
    if mood in ("urgent", "alert"):
        mix_at(buf, synth_glass_chime(semi(ping_hz, 6 if mood == "urgent" else -5), 0.22, 0.45), 0.075, 1.0)
    for idx, st in enumerate(intervals):
        v = VOWEL_ORDER[(idx + 2 + len(slug)) % len(VOWEL_ORDER)]
        f0 = semi(base_f0, st * 0.5)
        f1 = semi(f0, 0.0)
        syl = synth_formant_syllable(f0, f1, syl_dur * 1.05, v, breath=0.02, rng=rng, chorus=True)
        mix_at(buf, syl, lead + idx * (syl_dur + gap), 0.85)
    return apply_env(buf, 0.005, 0.05)


def build_voice_cue(faction: str, name: str, semitone_shift: int, dur: float, contour: list[int] | None = None) -> np.ndarray:
    rng = rng_for(f"{faction}:voice:{name}")
    steps = contour if contour is not None else [semitone_shift, semitone_shift + 2]
    buf = np.zeros(int((dur + 0.12) * SR), dtype=np.float64)
    syl_d = max((dur - 0.08) / max(len(steps), 1), 0.11)

    if faction == "bloom":
        mix_at(buf, synth_marimba_note(semi(440.0, semitone_shift), 0.18, 0.55), 0.0, 1.0)
        for i, st in enumerate(steps):
            v = VOWEL_ORDER[(i + len(name)) % len(VOWEL_ORDER)]
            f0 = semi(196.0, st * 0.45)
            mix_at(buf, synth_formant_syllable(f0, semi(f0, 1.0), syl_d, v, 0.05, rng), 0.05 + i * (syl_d + 0.02), 0.85)
        return greenhouse_reverb(buf, mix=0.18)

    if faction == "rustborn":
        mix_at(buf, synth_radio_squelch(rng, opening=True), 0.0, 0.75)
        for i, st in enumerate(steps):
            v = VOWEL_ORDER[(i + 1 + len(name)) % len(VOWEL_ORDER)]
            f0 = semi(148.0, st * 0.35)
            mix_at(buf, synth_formant_syllable(f0, semi(f0, -0.8), syl_d * 0.9, v, 0.08, rng), 0.04 + i * (syl_d + 0.018), 0.90)
        buf = np.tanh(bandpass_range(buf, 300.0, 3400.0) * 1.4)
        mix_at(buf, synth_radio_squelch(rng, opening=False), max(dur - 0.02, 0.12), 0.65)
        return apply_env(buf, 0.003, 0.02)

    # Lattice
    mix_at(buf, synth_glass_chime(semi(987.77, semitone_shift), 0.22, 0.55), 0.0, 1.0)
    for i, st in enumerate(steps):
        v = VOWEL_ORDER[(i + 2 + len(name)) % len(VOWEL_ORDER)]
        f0 = semi(277.0, st * 0.5)
        mix_at(buf, synth_formant_syllable(f0, f0, syl_d, v, 0.015, rng, chorus=True), 0.045 + i * (syl_d + 0.02), 0.85)
    return apply_env(buf, 0.004, 0.04)


# ---------------------------------------------------------------------------
# Original music stingers (select, peace, battle, victory, defeat)
# ---------------------------------------------------------------------------

def build_music_stinger(faction: str, kind: str) -> np.ndarray:
    rng = rng_for(f"{faction}:music:{kind}")
    durations = {"select": 3.0, "peace": 6.0, "battle": 6.0, "victory": 4.2, "defeat": 4.2}
    dur = durations[kind]
    buf = np.zeros(int(dur * SR), dtype=np.float64)

    if faction == "bloom":
        # D Dorian / D Major: cello + wooden marimba + soft organic pad
        d3 = 146.83
        if kind == "select":
            mix_at(buf, synth_cello_note(d3, 2.7, 0.70), 0.0, 1.0)
            mix_at(buf, synth_cello_note(semi(d3, 7), 2.5, 0.45), 0.20, 1.0)
            for i, st in enumerate([12, 14, 19, 21, 24]):
                mix_at(buf, synth_marimba_note(semi(d3, st), 0.65, 0.50), 0.10 + i * 0.24, 1.0)
        elif kind == "peace":
            chords = [(0.0, 3.0, [0, 7, 14]), (3.0, 3.0, [-2, 5, 12])]
            for t0, cd, notes in chords:
                for st in notes:
                    mix_at(buf, synth_cello_note(semi(d3, st), cd, 0.42), t0, 1.0)
            arp = [12, 19, 14, 21, 19, 12, 17, 14, 10, 17, 12, 19]
            for i, st in enumerate(arp):
                mix_at(buf, synth_marimba_note(semi(d3, st), 0.55, 0.34), 0.25 + i * 0.45, 1.0)
        elif kind == "battle":
            # Driving wooden log-drum pulse + bowed cello tension
            for beat in range(16):
                tb = beat * 0.35
                f_drum = 110.0 if beat % 4 == 0 else (155.0 if beat % 2 == 0 else 195.0)
                mix_at(buf, synth_marimba_note(f_drum, 0.22, 0.65 if beat % 4 == 0 else 0.40), tb, 1.0)
            for i, st in enumerate([0, 0, 3, 5, 0, 0, 6, 5]):
                mix_at(buf, synth_cello_note(semi(d3, st), 0.68, 0.55), i * 0.70, 1.0)
        elif kind == "victory":
            for st, t0 in [(0, 0.0), (7, 0.0), (4, 0.35), (12, 0.75), (16, 1.15)]:
                mix_at(buf, synth_cello_note(semi(d3, st), dur - t0 - 0.1, 0.46), t0, 1.0)
            for i, st in enumerate([12, 16, 19, 24, 28]):
                mix_at(buf, synth_marimba_note(semi(d3, st), 0.85, 0.48), 0.18 + i * 0.28, 1.0)
        else:  # defeat
            for i, (st, t0) in enumerate([(7, 0.0), (3, 0.9), (0, 1.8), (-5, 2.5)]):
                mix_at(buf, synth_cello_note(semi(d3, st), 1.6, 0.52), t0, 1.0)
                mix_at(buf, synth_marimba_note(semi(d3, st + 12), 0.5, 0.28), t0 + 0.05, 1.0)
        return greenhouse_reverb(apply_env(buf, 0.02, 0.22), mix=0.20)

    if faction == "rustborn":
        # Drop-C industrial baritone bass + struck steel girders + brake-drum hits
        c2 = 65.41
        if kind == "select":
            mix_at(buf, synth_girder_hit(310.0, 1.4, rng, 0.75), 0.0, 1.0)
            mix_at(buf, synth_baritone_bass(c2, 1.1, 0.85), 0.05, 1.0)
            mix_at(buf, synth_baritone_bass(semi(c2, 3), 0.55, 0.75), 1.15, 1.0)
            mix_at(buf, synth_baritone_bass(semi(c2, 7), 1.2, 0.85), 1.70, 1.0)
            mix_at(buf, synth_girder_hit(465.0, 1.1, rng, 0.60), 1.70, 1.0)
        elif kind == "peace":
            for i, st in enumerate([0, 0, -2, 0]):
                mix_at(buf, synth_baritone_bass(semi(c2, st), 1.45, 0.65), i * 1.48, 1.0)
            for i in range(6):
                mix_at(buf, synth_girder_hit(260.0 + (i % 3) * 55.0, 0.65, rng, 0.35), 0.35 + i * 0.95, 1.0)
        elif kind == "battle":
            riff = [0, 0, 3, 0, 5, 3, 6, 5, 0, 0, 3, 0, 7, 5, 3, 0]
            for i, st in enumerate(riff):
                tb = i * 0.36
                mix_at(buf, synth_baritone_bass(semi(c2, st), 0.34, 0.72), tb, 1.0)
                if i % 2 == 1:
                    mix_at(buf, synth_girder_hit(380.0 if i % 4 == 1 else 520.0, 0.32, rng, 0.65), tb, 1.0)
        elif kind == "victory":
            for i, (st, t0, l) in enumerate([(0, 0.0, 0.8), (5, 0.75, 0.8), (7, 1.50, 2.5), (12, 1.50, 2.5)]):
                mix_at(buf, synth_baritone_bass(semi(c2, st), l, 0.70), t0, 1.0)
            for t0, hz in [(0.0, 320.0), (0.75, 420.0), (1.50, 520.0)]:
                mix_at(buf, synth_girder_hit(hz, 1.4, rng, 0.62), t0, 1.0)
        else:  # defeat
            for st, t0 in [(3, 0.0), (0, 1.0), (-5, 2.1)]:
                mix_at(buf, synth_baritone_bass(semi(c2, st), 1.8, 0.70), t0, 1.0)
            mix_at(buf, synth_girder_hit(195.0, 2.6, rng, 0.55), 0.1, 1.0)
        return apply_env(buf, 0.01, 0.18)

    # Lattice: F# Lydian minimal glass marimba + harmonic sine swells + precision clicks
    fs4 = 369.99
    if kind == "select":
        for i, st in enumerate([0, 7, 11, 14, 18]):
            mix_at(buf, synth_glass_chime(semi(fs4, st), 1.6, 0.52), 0.05 + i * 0.22, 1.0)
        mix_at(buf, synth_cello_note(fs4 * 0.5, 2.6, 0.30), 0.15, 1.0)
    elif kind == "peace":
        notes = [0, 7, 11, 7, 2, 9, 14, 9, 0, 7, 11, 18]
        for i, st in enumerate(notes):
            mix_at(buf, synth_glass_chime(semi(fs4, st), 1.25, 0.42), 0.10 + i * 0.46, 1.0)
        t = np.linspace(0.0, dur, len(buf), endpoint=False)
        pad = 0.22 * np.sin(2.0 * np.pi * (fs4 * 0.5) * t) + 0.14 * np.sin(2.0 * np.pi * (semi(fs4 * 0.5, 7)) * t)
        buf += apply_env(pad, 0.8, 0.8)
    elif kind == "battle":
        arp = [0, 6, 7, 12, 7, 6, 0, -1, 0, 6, 11, 12, 11, 6, 7, 0]
        for i, st in enumerate(arp):
            tb = i * 0.35
            mix_at(buf, synth_glass_chime(semi(fs4, st), 0.45, 0.50), tb, 1.0)
            if i % 4 == 0:
                t_sub = np.linspace(0.0, 0.42, int(0.42 * SR), endpoint=False)
                sub = apply_env(np.sin(2.0 * np.pi * (92.5 * np.exp(-t_sub * 2.2)) * t_sub), 0.004, 0.08)
                mix_at(buf, sub, tb, 0.72)
    elif kind == "victory":
        for i, st in enumerate([0, 4, 7, 11, 14, 18, 24]):
            mix_at(buf, synth_glass_chime(semi(fs4, st), 2.0, 0.45), 0.06 + i * 0.24, 1.0)
        t = np.linspace(0.0, dur, len(buf), endpoint=False)
        swell = (
            np.sin(2.0 * np.pi * (fs4 * 0.5) * t)
            + 0.7 * np.sin(2.0 * np.pi * semi(fs4 * 0.5, 7) * t)
            + 0.5 * np.sin(2.0 * np.pi * semi(fs4 * 0.5, 11) * t)
        )
        buf += apply_env(swell * 0.22, 0.5, 0.8)
    else:  # defeat
        for i, st in enumerate([12, 7, 3, 0, -5]):
            mix_at(buf, synth_glass_chime(semi(fs4, st), 1.4, 0.45), 0.08 + i * 0.55, 1.0)
    return apply_env(buf, 0.015, 0.22)


# ---------------------------------------------------------------------------
# Original fallback SFX (weapons, destroy, construct, activate, gate_in)
# ---------------------------------------------------------------------------

def build_sfx_cue(faction: str, name: str) -> np.ndarray:
    rng = rng_for(f"{faction}:sfx:{name}")

    if name.startswith("weapon_"):
        kind = name[len("weapon_") :]
        dur = {"light": 0.24, "heavy": 0.46, "aa": 0.20}[kind]
        n = int(dur * SR)
        t = np.linspace(0.0, dur, n, endpoint=False)
        noise = rng.standard_normal(n)
        if faction == "bloom":
            if kind == "light":
                # Pneumatic thorn pop + woody whip
                y = np.sin(2.0 * np.pi * (280.0 * np.exp(-t * 22.0)) * t) * np.exp(-t * 20.0)
                y += 0.45 * bandpass_range(noise, 700.0, 3800.0) * np.exp(-t * 32.0)
            elif kind == "heavy":
                # Hollow gourd mortar thump
                y = np.sin(2.0 * np.pi * (145.0 * np.exp(-t * 8.0) + 52.0) * t) * np.exp(-t * 9.0)
                y += 0.35 * bandpass_range(noise, 180.0, 950.0) * np.exp(-t * 14.0)
            else:
                # Crisp spore flak puff
                y = bandpass_range(noise, 900.0, 4600.0) * np.exp(-t * 28.0)
                y += 0.4 * np.sin(2.0 * np.pi * 620.0 * t) * np.exp(-t * 35.0)
        elif faction == "rustborn":
            if kind == "light":
                # Autocannon crack + casing clink
                y = np.tanh(2.5 * np.sin(2.0 * np.pi * (190.0 * np.exp(-t * 18.0)) * t)) * np.exp(-t * 18.0)
                y += 0.6 * bandpass_range(noise, 400.0, 4200.0) * np.exp(-t * 26.0)
                y += 0.25 * synth_girder_hit(2400.0, dur, rng, 0.5)
            elif kind == "heavy":
                # Heavy hydraulic cannon boom
                y = np.tanh(2.2 * np.sin(2.0 * np.pi * (110.0 * np.exp(-t * 6.5) + 40.0) * t)) * np.exp(-t * 6.5)
                y += 0.55 * lowpass(noise, 1400.0) * np.exp(-t * 10.0)
            else:
                # Rattling flak burst
                y = bandpass_range(noise, 600.0, 5200.0) * (1.0 + 0.5 * np.sin(2.0 * np.pi * 38.0 * t)) * np.exp(-t * 22.0)
        else:  # lattice
            if kind == "light":
                # Crystalline chime snap
                y = synth_glass_chime(1480.0, dur, 0.7) + 0.35 * np.sin(2.0 * np.pi * (920.0 * np.exp(-t * 18.0)) * t) * np.exp(-t * 22.0)
            elif kind == "heavy":
                # Harmonic beam pulse + sub collapse
                y = synth_glass_chime(587.3, dur, 0.65) + 0.55 * np.sin(2.0 * np.pi * (120.0 * np.exp(-t * 5.0) + 55.0) * t) * np.exp(-t * 7.5)
            else:
                # Rapid needle chime burst
                y = synth_glass_chime(2217.0, dur, 0.7) + 0.3 * bandpass_range(noise, 2400.0, 7200.0) * np.exp(-t * 36.0)
        return apply_env(y, 0.002, 0.025)

    if name.startswith("destroy_") or name == "nuke_impact":
        dur = {"destroy_small": 0.42, "destroy_med": 0.65, "destroy_struct": 0.78, "destroy_huge": 1.15, "nuke_impact": 1.85}[name]
        n = int(dur * SR)
        t = np.linspace(0.0, dur, n, endpoint=False)
        noise = rng.standard_normal(n)
        f_drop = 95.0 if name != "nuke_impact" else 68.0
        sub = np.sin(2.0 * np.pi * (f_drop * np.exp(-t * (4.5 / dur)) + 32.0) * t) * np.exp(-t * (3.6 / dur))
        if faction == "bloom":
            crackle = bandpass_range(noise, 500.0, 2800.0) * np.exp(-t * (6.5 / dur))
            wood = synth_marimba_note(190.0 if name != "destroy_small" else 320.0, dur, 0.45)
            return apply_env(sub + 0.65 * crackle + wood, 0.002, 0.06)
        if faction == "rustborn":
            crunch = lowpass(noise, 2200.0) * np.exp(-t * (4.5 / dur))
            metal = synth_girder_hit(175.0 if name != "destroy_small" else 340.0, dur, rng, 0.65)
            return apply_env(np.tanh((sub + 0.75 * crunch + metal) * 1.4), 0.002, 0.07)
        # Lattice: crystalline implosion flash
        shatter = bandpass_range(noise, 1800.0, 7200.0) * np.exp(-t * (7.5 / dur))
        chime = synth_glass_chime(660.0 if name != "destroy_small" else 1320.0, dur, 0.55)
        return apply_env(sub * 0.9 + 0.55 * shatter + chime, 0.002, 0.08)

    if name == "construct_start":
        dur = 0.45
        n = int(dur * SR)
        t = np.linspace(0.0, dur, n, endpoint=False)
        if faction == "bloom":
            return greenhouse_reverb(synth_marimba_note(293.66, dur, 0.6) + synth_cello_note(146.83, dur, 0.45), 0.2)
        if faction == "rustborn":
            hiss = bandpass_range(rng.standard_normal(n), 1200.0, 4800.0) * np.exp(-t * 7.0)
            return apply_env(synth_girder_hit(280.0, dur, rng, 0.6) + 0.45 * hiss, 0.004, 0.04)
        return apply_env(synth_glass_chime(740.0, dur, 0.6) + synth_glass_chime(1108.7, dur, 0.45), 0.004, 0.05)

    if name == "construct_loop":
        dur = 1.6
        n = int(dur * SR)
        t = np.linspace(0.0, dur, n, endpoint=False)
        if faction == "bloom":
            hum = 0.5 * np.sin(2.0 * np.pi * 110.0 * t) + 0.25 * np.sin(2.0 * np.pi * 165.0 * t)
            pulse = 0.65 + 0.35 * np.sin(2.0 * np.pi * 1.25 * t)
            rustle = bandpass_range(rng.standard_normal(n), 400.0, 1400.0) * 0.14
            return apply_env(hum * pulse + rustle, 0.06, 0.06)
        if faction == "rustborn":
            rumble = 0.5 * np.sin(2.0 * np.pi * 72.0 * t) + 0.3 * np.sin(2.0 * np.pi * 144.0 * t)
            spark = bandpass_range(rng.standard_normal(n), 1800.0, 5200.0) * (0.12 + 0.10 * np.sin(2.0 * np.pi * 6.0 * t))
            return apply_env(np.tanh((rumble + spark) * 1.2), 0.06, 0.06)
        hum = 0.45 * np.sin(2.0 * np.pi * 220.0 * t) + 0.25 * np.sin(2.0 * np.pi * 330.0 * t) + 0.12 * np.sin(2.0 * np.pi * 660.0 * t)
        shimmer = 0.75 + 0.25 * np.sin(2.0 * np.pi * 2.5 * t)
        return apply_env(hum * shimmer, 0.06, 0.06)

    if name == "activate":
        dur = 0.52
        buf = np.zeros(int(dur * SR), dtype=np.float64)
        if faction == "bloom":
            mix_at(buf, synth_marimba_note(293.66, 0.35, 0.65), 0.0, 1.0)
            mix_at(buf, synth_marimba_note(440.0, 0.40, 0.75), 0.11, 1.0)
            return greenhouse_reverb(buf, 0.2)
        if faction == "rustborn":
            mix_at(buf, synth_girder_hit(240.0, 0.35, rng, 0.70), 0.0, 1.0)
            mix_at(buf, synth_girder_hit(360.0, 0.38, rng, 0.75), 0.12, 1.0)
            return apply_env(buf, 0.003, 0.04)
        mix_at(buf, synth_glass_chime(740.0, 0.35, 0.60), 0.0, 1.0)
        mix_at(buf, synth_glass_chime(1480.0, 0.40, 0.70), 0.10, 1.0)
        return apply_env(buf, 0.003, 0.04)

    # gate_in (ACU warp-in / arrival)
    dur = 1.4
    n = int(dur * SR)
    t = np.linspace(0.0, dur, n, endpoint=False)
    if faction == "bloom":
        sweep = np.sin(2.0 * np.pi * (85.0 + 180.0 * (1.0 - np.exp(-t * 2.5))) * t) * np.exp(-t * 1.8)
        chord = synth_cello_note(146.83, dur, 0.55) + synth_marimba_note(440.0, dur, 0.45)
        return greenhouse_reverb(apply_env(sweep + chord, 0.01, 0.15), 0.25)
    if faction == "rustborn":
        thud = np.sin(2.0 * np.pi * (120.0 * np.exp(-t * 6.0) + 42.0) * t) * np.exp(-t * 3.0)
        clang = synth_girder_hit(220.0, dur, rng, 0.7)
        steam = bandpass_range(rng.standard_normal(n), 800.0, 4200.0) * np.exp(-t * 2.5) * 0.35
        return apply_env(np.tanh((thud + clang + steam) * 1.3), 0.005, 0.12)
    sweep = np.sin(2.0 * np.pi * (240.0 + 680.0 * (1.0 - np.exp(-t * 3.0))) * t) * np.exp(-t * 2.2)
    chord = synth_glass_chime(740.0, dur, 0.55) + synth_glass_chime(1108.7, dur, 0.45)
    return apply_env(sweep * 0.7 + chord, 0.008, 0.14)


def generate_faction(faction: str) -> int:
    audio_root = os.path.join(PKG, "factions", faction, "audio")
    count = 0

    # 1. Announcer cues (16 events)
    for slug, mood, intervals in ANNOUNCER_EVENTS:
        out = os.path.join(audio_root, "announcer", f"{faction}_announcer_{slug}.wav")
        normalize_and_write_wav(out, build_announcer_cue(faction, slug, mood, intervals), target_peak=0.52)
        count += 1

    # 2. Category selection voices (11) & order acknowledgements (5)
    for cat, shift, dur in SELECT_CATEGORIES:
        out = os.path.join(audio_root, "voice", f"{faction}_select_{cat}.wav")
        normalize_and_write_wav(out, build_voice_cue(faction, f"select_{cat}", shift, dur), target_peak=0.50)
        count += 1
    for kind, contour, dur in ACK_KINDS:
        out = os.path.join(audio_root, "voice", f"{faction}_ack_{kind}.wav")
        normalize_and_write_wav(out, build_voice_cue(faction, f"ack_{kind}", 0, dur, contour=contour), target_peak=0.50)
        count += 1

    # 3. Music stingers (5)
    for kind in ("select", "peace", "battle", "victory", "defeat"):
        out = os.path.join(audio_root, "music", f"{faction}_music_{kind}.wav")
        normalize_and_write_wav(out, build_music_stinger(faction, kind), target_peak=0.48)
        count += 1

    # 4. Fallback weapon / destroy / movement / construct / gate_in SFX (12)
    for name in ("weapon_light", "weapon_heavy", "weapon_aa", "destroy_small", "destroy_med", "destroy_huge", "destroy_struct", "nuke_impact"):
        out = os.path.join(audio_root, "weapons", f"{faction}_{name}.wav")
        normalize_and_write_wav(out, build_sfx_cue(faction, name), target_peak=0.52)
        count += 1
    for name in ("construct_start", "construct_loop", "activate", "gate_in"):
        out = os.path.join(audio_root, "movement", f"{faction}_{name}.wav")
        normalize_and_write_wav(out, build_sfx_cue(faction, name), target_peak=0.48)
        count += 1

    return count


def main() -> None:
    factions = sys.argv[1:] or ["bloom", "rustborn", "lattice"]
    total = 0
    for f in factions:
        n = generate_faction(f)
        print(f"wrote {n} original WAVs for {f}")
        total += n
    print(f"total: {total} original faction WAVs under {PKG}/factions/*/audio/")


if __name__ == "__main__":
    main()
