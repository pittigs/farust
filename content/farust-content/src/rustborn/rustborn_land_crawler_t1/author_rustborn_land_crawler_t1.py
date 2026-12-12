#!/usr/bin/env python3
"""Authoring script for `rustborn_land_crawler_t1` (Rustborn Salvage Fleets T1 mobile factory).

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

ID = "rustborn_land_crawler_t1"


def main():
    roster.author(ID)
    rc.write_icons(HERE, ID, frame_kind="gantry", role="factory", tier=1, comment="Rustborn U-gantry frame, factory glyph, T1 pip")
    rc.write_ogg(HERE, f"{ID}_select.ogg", rc.synth_radio_select(seed=401, tone_hz=250.0, pitch2=380.0, dur=0.40))
    rc.write_wav(HERE, f"{ID}_move.wav", rc.synth_diesel_treads(seed=402, base_hz=34.0, clank_rate=4.5, dur=1.4))
    rc.write_wav(HERE, f"{ID}_build.wav", rc.synth_weld_build(seed=403, dur=1.2))
    rc.write_wav(HERE, f"{ID}_deploy.wav", rc.synth_hydraulic_deploy(seed=404, dur=1.3))


if __name__ == "__main__":
    main()
