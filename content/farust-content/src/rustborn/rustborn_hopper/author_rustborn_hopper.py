#!/usr/bin/env python3
"""Authoring script for `rustborn_hopper` (Rustborn Salvage Fleets T1 hover / jump-jet raider).

Phase 186: the mesh, clips and textures are built by ../kit/author_rustborn_roster186.py (the
Rustborn roster on the Phase 184 art standard); this script keeps the strategic icons and the
voice/sound set it always wrote and delegates the rest. Python 3 standard library only (+ rsvg-convert
and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "kit"))
import rustborn_common as rc  # noqa: E402
import author_rustborn_roster186 as roster  # noqa: E402

ID = "rustborn_hopper"


def synth_hover_jets(seed=802, dur=0.7, rate=48000):
    """Loopable turbine hover-jet roar + pulsed jump-jet whine."""
    rng = rc.make_noise(seed)
    n = int(rate * dur)
    out = []
    lp1, lp2 = 0.0, 0.0
    for i in range(n):
        t = i / rate
        f_turb = round(165.0 * dur) / dur
        f_pulse = round(7.0 * dur) / dur
        whine = 0.36 * math.sin(2 * math.pi * f_turb * t) + 0.20 * math.sin(2 * math.pi * (f_turb * 2.0) * t)
        nz = rng()
        lp1 += 0.25 * (nz - lp1)
        lp2 += 0.06 * (lp1 - lp2)
        jet = (lp1 - 0.5 * lp2) * (0.75 + 0.25 * math.sin(2 * math.pi * f_pulse * t))
        out.append(0.45 * whine + 0.65 * jet)
    return out


def main():
    roster.author(ID)
    rc.write_icons(HERE, ID, frame_kind="land", role="raider", tier=1, comment="Rustborn cargo tag, double-chevron raider glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=801, tone_hz=520.0, pitch2=780.0))
    rc.write_wav(HERE, f"{ID}_move.wav", synth_hover_jets(seed=802, dur=0.7))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=803, punch_hz=155.0, dur=0.35, burst=3))


if __name__ == "__main__":
    main()
