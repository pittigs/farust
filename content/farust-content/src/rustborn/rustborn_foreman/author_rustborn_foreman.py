#!/usr/bin/env python3
"""Authoring script for `rustborn_foreman` (Rustborn Salvage Fleets ACU — "The Foreman").

Phase 186: the mesh, clips and textures are built by ../kit/author_rustborn_roster186.py (the
Rustborn roster on the Phase 184 art standard); this script keeps the strategic icons and the
voice/sound set it always wrote and delegates the rest. Python 3 standard library only (+ rsvg-convert
and ffmpeg). Licence: CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "kit"))
import rustborn_common as rc  # noqa: E402
import author_rustborn_roster186 as roster  # noqa: E402

ID = "rustborn_foreman"


def main():
    roster.author(ID)
    rc.write_icons(HERE, ID, frame_kind="acu", role="commander", tier=0, comment="Rustborn ACU cargo tag, crown notch, command star")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=201, tone_hz=280.0, pitch2=440.0, dur=0.40))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=202, base_hz=36.0, clank_rate=5.0, dur=1.2))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=203, punch_hz=92.0, dur=0.45, burst=2))
    rc.write_wav(HERE, f"{ID}_build.wav", rc.synth_weld_build(seed=204, dur=1.2))


if __name__ == "__main__":
    main()
