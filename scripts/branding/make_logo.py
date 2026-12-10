#!/usr/bin/env python3
"""Frontier Rift logo generator (emblem "Horizon", stacked logo B2, banner, app icons).

Text is converted to outlines with fontTools, so the SVGs need no installed font.
Fonts (SIL OFL 1.1) live next to this script's output in assets/branding/fonts/.

    python3 scripts/branding/make_logo.py            # writes assets/branding/
Needs: fontTools, rsvg-convert, ImageMagick (magick) for PNG / ICO.
"""
import os
import shutil
import subprocess
import sys

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "assets", "branding")
FONTS = os.path.join(OUT, "fonts")

NAME = "FRONTIER RIFT"
TAGLINE = "REAL-TIME STRATEGY"
INK_LIGHT = "#e8edf2"  # wordmark on dark backgrounds
INK_DARK = "#141a21"  # wordmark on light backgrounds
ACCENT = "#ffb347"
ACCENT_DARK = "#c2560f"


def text_path(font_file, text, size, tracking_em, x, y, anchor="middle"):
    """Returns (svg path d, width) for `text` at `size` px, baseline y, letter spacing in em."""
    font = TTFont(font_file)
    gs = font.getGlyphSet()
    cmap = font.getBestCmap()
    upm = font["head"].unitsPerEm
    scale = size / upm
    hmtx = font["hmtx"]
    names = [cmap[ord(c)] for c in text]
    track = tracking_em * upm
    advances = [hmtx[n][0] for n in names]
    width_u = sum(advances) + track * (len(names) - 1)
    width = width_u * scale
    start = x - width / 2 if anchor == "middle" else x
    pen = SVGPathPen(gs, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
    cursor = 0.0
    for n, adv in zip(names, advances):
        # font units -> px, y flipped, positioned at the cursor
        t = TransformPen(pen, (scale, 0, 0, -scale, start + cursor * scale, y))
        gs[n].draw(t)
        cursor += adv + track
    return pen.getCommands(), width


DEFS = """
  <linearGradient id="fr-rift" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0" stop-color="#fff6d8"/><stop offset=".5" stop-color="#ffb347"/><stop offset="1" stop-color="#ff5a1f"/>
  </linearGradient>
  <linearGradient id="fr-ground" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0" stop-color="#34404d"/><stop offset="1" stop-color="#121820"/>
  </linearGradient>
  <radialGradient id="fr-sky" cx="50%" cy="70%" r="70%">
    <stop offset="0" stop-color="#3a2416"/><stop offset=".5" stop-color="#141b26"/><stop offset="1" stop-color="#0b1018"/>
  </radialGradient>
  <filter id="fr-glow" x="-60%" y="-60%" width="220%" height="220%">
    <feGaussianBlur stdDeviation="2.5" result="b"/>
    <feMerge><feMergeNode in="b"/><feMergeNode in="SourceGraphic"/></feMerge>
  </filter>
  <clipPath id="fr-disc"><circle cx="50" cy="50" r="43"/></clipPath>
"""


def emblem(tx=0.0, ty=0.0, s=1.0, stars=True, glow=True):
    """The round "Horizon" emblem in a 100x100 box, placed at (tx, ty) scaled by s."""
    f = ' filter="url(#fr-glow)"' if glow else ""
    star = (
        '<circle cx="30" cy="24" r=".8" fill="#cfd8e3"/><circle cx="72" cy="20" r=".7" fill="#cfd8e3"/>'
        '<circle cx="80" cy="38" r=".6" fill="#cfd8e3"/><circle cx="22" cy="44" r=".6" fill="#cfd8e3"/>'
        if stars
        else ""
    )
    return f"""<g transform="translate({tx} {ty}) scale({s})">
  <circle cx="50" cy="50" r="44" fill="url(#fr-sky)" stroke="#4a5a6c" stroke-width="2"/>
  <g clip-path="url(#fr-disc)">
    {star}
    <path d="M-10,70 Q50,52 110,70 L110,110 L-10,110 Z" fill="url(#fr-ground)"/>
    <path d="M-10,70 Q50,52 110,70" fill="none" stroke="#ffb347" stroke-width="{1.6 if glow else 3}"{f}/>
    <path d="M50,5 L53.5,30 L51,34 L54,46 L50,61 L46,46 L49,34 L46.5,30 Z" fill="url(#fr-rift)"{f}/>
    <path d="M50,61 L52.5,72 L49,80 L51,96 L47.5,80 L48,72 Z" fill="#ff5a1f" opacity=".6"/>
  </g>
</g>"""


def emblem_small():
    """Simplified emblem for 16-48 px: thicker strokes, no stars, no blur."""
    return """<g>
  <circle cx="50" cy="50" r="46" fill="#141b26" stroke="#5a6b7e" stroke-width="5"/>
  <clipPath id="fr-disc-s"><circle cx="50" cy="50" r="43"/></clipPath>
  <g clip-path="url(#fr-disc-s)">
    <path d="M-10,70 Q50,52 110,70 L110,110 L-10,110 Z" fill="#2c3642"/>
    <path d="M-10,70 Q50,52 110,70" fill="none" stroke="#ffb347" stroke-width="5"/>
    <path d="M50,4 L58,34 L50,64 L42,34 Z" fill="url(#fr-rift)"/>
  </g>
</g>"""


def svg(w, h, body, bg=None):
    rect = f'<rect width="{w}" height="{h}" fill="{bg}"/>' if bg else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">\n'
        f"<title>Frontier Rift</title>\n<defs>{DEFS}</defs>\n{rect}\n{body}\n</svg>\n"
    )


def write(name, data):
    p = os.path.join(OUT, name)
    with open(p, "w") as f:
        f.write(data)
    return p


def png(src, dst, w, h=None):
    h = h or w
    subprocess.run(["rsvg-convert", "-w", str(w), "-h", str(h), "-o", os.path.join(OUT, dst), src], check=True)


def main():
    michroma = os.path.join(FONTS, "Michroma-Regular.ttf")
    chakra = os.path.join(FONTS, "ChakraPetch-SemiBold.ttf")
    for f in (michroma, chakra):
        if not os.path.exists(f):
            sys.exit(f"missing font {f} (see assets/branding/README.md)")
    os.makedirs(os.path.join(OUT, "icons"), exist_ok=True)
    os.makedirs(os.path.join(OUT, "ui"), exist_ok=True)

    # Emblem (app icon master) and simplified small-size variant.
    emb = write("emblem.svg", svg(100, 100, emblem()))
    emb_s = write("emblem-small.svg", svg(100, 100, emblem_small()))

    # Stacked logo B2: emblem, name, tagline. 800 x 480.
    def stacked(ink, accent):
        name_d, _ = text_path(michroma, NAME, 46, 0.24, 400, 392)
        tag_d, _ = text_path(chakra, TAGLINE, 22, 0.42, 400, 448)
        return (
            emblem(260, 20, 2.8)
            + f'\n<path d="{name_d}" fill="{ink}"/>\n<path d="{tag_d}" fill="{accent}"/>'
        )

    write("logo.svg", svg(800, 480, stacked(INK_LIGHT, ACCENT)))
    write("logo-on-light.svg", svg(800, 480, stacked(INK_DARK, ACCENT_DARK)))
    write("logo-on-dark-bg.svg", svg(800, 480, stacked(INK_LIGHT, ACCENT), bg="#0d1117"))

    # Horizontal lockup: emblem left, name + tagline right.
    name_d, name_w = text_path(michroma, NAME, 40, 0.24, 150, 78, anchor="start")
    tag_d, _ = text_path(chakra, TAGLINE, 17, 0.42, 152, 118, anchor="start")
    w = int(150 + name_w + 20)
    write(
        "logo-horizontal.svg",
        svg(w, 150, emblem(10, 15, 1.2) + f'\n<path d="{name_d}" fill="{INK_LIGHT}"/>\n<path d="{tag_d}" fill="{ACCENT}"/>'),
    )

    # README / social banner 1280x640 (GitHub social preview size).
    bn_name, _ = text_path(michroma, NAME, 64, 0.24, 640, 470)
    bn_tag, _ = text_path(chakra, TAGLINE, 26, 0.42, 640, 528)
    banner = (
        '<radialGradient id="fr-bg" cx="50%" cy="45%" r="70%"><stop offset="0" stop-color="#1b1712"/>'
        '<stop offset="1" stop-color="#090c11"/></radialGradient><rect width="1280" height="640" fill="url(#fr-bg)"/>'
        + emblem(510, 90, 2.6)
        + f'\n<path d="{bn_name}" fill="{INK_LIGHT}"/>\n<path d="{bn_tag}" fill="{ACCENT}"/>'
    )
    banner_svg = write("banner.svg", svg(1280, 640, banner))
    png(banner_svg, "banner.png", 1280, 640)
    png(os.path.join(OUT, "logo.svg"), "logo.png", 1600, 960)

    # App icons: detailed emblem >= 64 px, simplified below.
    sizes = [16, 24, 32, 48, 64, 128, 256, 512, 1024]
    for s in sizes:
        png(emb if s >= 64 else emb_s, f"icons/icon-{s}.png", s)
    # Phase 166: main-menu emblem, embedded in the binary (96 logical px at UI scale up to 200 %).
    png(emb, "ui/menu-emblem-192.png", 192)
    ico_in = [os.path.join(OUT, f"icons/icon-{s}.png") for s in (16, 24, 32, 48, 64, 128, 256)]
    subprocess.run(["magick", *ico_in, os.path.join(OUT, "icons/frontier-rift.ico")], check=True)
    print("wrote", OUT)


if __name__ == "__main__":
    main()
