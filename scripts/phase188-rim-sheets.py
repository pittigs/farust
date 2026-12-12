#!/usr/bin/env python3
"""Phase 188: before / after sheets of the content rim light for the nine Phase 184 pilots.

For each pilot it renders `farust asset view` tiles with the rim (`after`) and with
`--no-rim` (`before`), at close zoom and at play zoom (camera at 25 m, 1080p, centre crop
x2), on the dark review ground `#040504` and on the viewer's default ground. Each sheet is
`docs/art/phase188/<id>.png` (960 x 1280). Only our own units are rendered; no FA data is read.

usage: scripts/phase188-rim-sheets.py [--bin target/release/farust] [--out docs/art/phase188]
Needs Python 3 with Pillow and a GPU the viewer can use.
"""

import argparse
import os
import subprocess
import sys
import tempfile

from PIL import Image, ImageDraw

PILOTS = [
    "bloom_land_nursery",
    "bloom_thornback",
    "bloom_wasp",
    "lattice_land_matrix",
    "lattice_needle",
    "lattice_prism_drone",
    "rustborn_buzzard",
    "rustborn_clanker",
    "rustborn_generator",
]
# Close-zoom camera distance (m): structures are larger.
CLOSE_DIST = {"bloom_land_nursery": 3.0, "lattice_land_matrix": 3.0, "rustborn_generator": 2.0}
GROUNDS = [("#040504", "dark ground #040504"), (None, "default ground")]
TILE = (480, 300)
LABEL_H = 16


def render(binary, pkg, unit, out, rim, ground, play):
    cmd = [binary, "asset", "view", pkg, unit]
    if ground:
        cmd += ["--ground", ground]
    if not rim:
        cmd.append("--no-rim")
    if play:
        cmd += ["--distance", "25", "--size", "1920x1080"]
    else:
        cmd += ["--distance", str(CLOSE_DIST.get(unit, 1.6)), "--size", "%dx%d" % TILE]
    cmd += ["--snapshot", out]
    env = dict(os.environ, FA_PATH="/nonexistent")
    subprocess.run(cmd, check=True, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    im = Image.open(out).convert("RGB")
    if play:
        w, h = TILE[0] // 2, TILE[1] // 2
        cx, cy = im.width // 2, im.height // 2
        im = im.crop((cx - w // 2, cy - h // 2, cx + w // 2, cy + h // 2)).resize(TILE, Image.NEAREST)
    return im


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default="target/release/farust")
    ap.add_argument("--pkg", default="content/farust-content")
    ap.add_argument("--out", default="docs/art/phase188")
    ap.add_argument("--units", default=",".join(PILOTS))
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    rows = [(g, gl, play) for (g, gl) in GROUNDS for play in (False, True)]
    with tempfile.TemporaryDirectory() as tmp:
        for unit in a.units.split(","):
            sheet = Image.new("RGB", (TILE[0] * 2, LABEL_H + len(rows) * (TILE[1] + LABEL_H)), (24, 24, 24))
            d = ImageDraw.Draw(sheet)
            d.text((6, 2), "%s - Phase 188 content rim light: before (no rim) | after" % unit, fill=(230, 230, 230))
            for r, (ground, glabel, play) in enumerate(rows):
                y = LABEL_H + r * (TILE[1] + LABEL_H)
                for c, rim in enumerate((False, True)):
                    tile = render(a.bin, a.pkg, unit, os.path.join(tmp, "t.png"), rim, ground, play)
                    sheet.paste(tile, (c * TILE[0], y + LABEL_H))
                    d.text((c * TILE[0] + 6, y + 2), "%s - %s - %s" % ("after" if rim else "before", glabel,
                                                                        "play zoom (25 m, crop x2)" if play else "close (%.1f m)" % CLOSE_DIST.get(unit, 1.6)),
                           fill=(230, 230, 230))
            path = os.path.join(a.out, unit + ".png")
            sheet.save(path, optimize=True)
            print(path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
