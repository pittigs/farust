#!/usr/bin/env python3
"""Authoring script for `rustborn_refinery_crawler` (Rustborn Salvage Fleets T2 mobile refinery).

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

ID = "rustborn_refinery_crawler"


def main():
    roster.author(ID)
    rc.write_icons(HERE, ID, frame_kind="clamp", role="refinery", tier=2, comment="Rustborn clamp block, refinery funnel glyph, T2 pips")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=601, tone_hz=310.0, pitch2=465.0))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=602, base_hz=40.0, clank_rate=5.5, dur=1.1))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=603, dur=1.2))


if __name__ == "__main__":
    main()
