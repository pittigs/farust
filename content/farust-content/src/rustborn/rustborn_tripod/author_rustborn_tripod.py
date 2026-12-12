#!/usr/bin/env python3
"""Authoring script for `rustborn_tripod` (Rustborn Salvage Fleets T1 deployable PD turret).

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

ID = "rustborn_tripod"


def main():
    roster.author(ID)
    rc.write_icons(HERE, ID, frame_kind="clamp", role="turret", tier=1, comment="Rustborn clamp block (deployed turret), PD glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=901, tone_hz=450.0, pitch2=675.0))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=902, dur=1.2))
    rc.write_wav(HERE, f"{ID}_fire.wav", rc.synth_cannon_fire(seed=903, punch_hz=140.0, dur=0.35, burst=2))


if __name__ == "__main__":
    main()
