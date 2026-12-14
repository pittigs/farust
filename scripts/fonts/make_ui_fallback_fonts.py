#!/usr/bin/env python3
"""Phase 170: builds the bundled UI fonts in assets/fonts/.

- NotoSans-UI-subset.ttf: Noto Sans Regular (SIL OFL 1.1), Latin-1, Latin Extended-A / B,
  Greek and Cyrillic. The interface body font (`ui_font=noto`, the default) and the
  fallback for letters the FA fonts or the 3x5 font lack.
- NotoSans-Medium-UI-subset.ttf, NotoSans-Bold-UI-subset.ttf: Noto Sans Medium and Bold
  (SIL OFL 1.1), the same characters: the title and bold interface fonts.
- NotoSansCJK-UI-subset.ttf: Noto Sans CJK SC Regular (SIL OFL 1.1), subset to every
  character of data/loc/farust/*.lua plus Latin, Cyrillic, Greek, CJK punctuation,
  fullwidth forms and Hangul compatibility jamo (IME preedit), converted from CFF cubic
  outlines to TrueType quadratic `glyf` outlines (src/ttf.rs reads `glyf` only).
- NotoSansArabic-UI-subset.ttf: Noto Sans Arabic Regular (SIL OFL 1.1), Arabic letters,
  digits and Presentation Forms-B (the shaping in src/ui_kit/bidi.rs maps to them).

Needs fontTools (`pip install fonttools`) and the Noto CJK / Noto Arabic fonts (any
distribution package; pass the paths with --latin / --cjk / --arabic).
Run: python3 scripts/fonts/make_ui_fallback_fonts.py
"""
import argparse
import glob
import os

from fontTools import subset
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont, newTable

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def loc_chars():
    chars = set()
    for path in glob.glob(os.path.join(ROOT, "data", "loc", "farust", "*.lua")):
        with open(path, encoding="utf-8") as f:
            chars |= set(f.read())
    return {ord(c) for c in chars if ord(c) >= 0x20}


def ranges(*pairs):
    out = set()
    for a, b in pairs:
        out |= set(range(a, b + 1))
    return out


def cff_to_glyf(font):
    """Replaces the CFF table with quadratic glyf/loca (max error 1 unit)."""
    glyph_order = font.getGlyphOrder()
    gs = font.getGlyphSet()
    glyf = newTable("glyf")
    glyf.glyphOrder = glyph_order
    glyf.glyphs = {}
    for name in glyph_order:
        pen = TTGlyphPen(gs)
        gs[name].draw(Cu2QuPen(pen, 1.0, reverse_direction=True))
        glyf.glyphs[name] = pen.glyph()
    font["glyf"] = glyf
    font["loca"] = newTable("loca")
    del font["CFF "]
    if "VORG" in font:
        del font["VORG"]
    font["maxp"] = newTable("maxp")
    maxp = font["maxp"]
    maxp.tableVersion = 0x00010000
    for attr in ("maxZones", "maxTwilightPoints", "maxStorage", "maxFunctionDefs", "maxInstructionDefs",
                 "maxStackElements", "maxSizeOfInstructions", "maxComponentElements"):
        setattr(maxp, attr, 0)
    maxp.maxZones = 1
    maxp.maxComponentDepth = 0
    font["head"].glyphDataFormat = 0
    font.sfntVersion = "\x00\x01\x00\x00"
    font["post"].formatType = 3.0


def build(src, number, unicodes, out, to_glyf):
    font = TTFont(src, fontNumber=number, lazy=False)
    opts = subset.Options()
    opts.layout_features = []
    opts.name_IDs = ["*"]
    opts.name_languages = ["*"]
    opts.notdef_outline = True
    opts.hinting = False
    opts.desubroutinize = True
    opts.drop_tables += ["GSUB", "GPOS", "GDEF", "BASE", "vhea", "vmtx", "DSIG"]
    sub = subset.Subsetter(opts)
    sub.populate(unicodes=sorted(unicodes))
    sub.subset(font)
    if to_glyf and "CFF " in font:
        cff_to_glyf(font)
    font.save(out)
    print(f"{out}: {len(font.getBestCmap())} chars, {os.path.getsize(out)} bytes")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--latin", default="/usr/share/fonts/noto/NotoSans-Regular.ttf")
    ap.add_argument("--latin-medium", default="/usr/share/fonts/noto/NotoSans-Medium.ttf")
    ap.add_argument("--latin-bold", default="/usr/share/fonts/noto/NotoSans-Bold.ttf")
    ap.add_argument("--cjk", default="/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc")
    ap.add_argument("--cjk-index", type=int, default=2, help="TTC index of Noto Sans CJK SC")
    ap.add_argument("--arabic", default="/usr/share/fonts/noto/NotoSansArabic-Regular.ttf")
    a = ap.parse_args()
    out_dir = os.path.join(ROOT, "assets", "fonts")
    os.makedirs(out_dir, exist_ok=True)
    latin = ranges((0x20, 0x7E), (0xA0, 0x24F), (0x370, 0x3FF), (0x400, 0x4FF), (0x2010, 0x2027), (0x20AC, 0x20AC))
    build(a.latin, 0, latin, os.path.join(out_dir, "NotoSans-UI-subset.ttf"), True)
    build(a.latin_medium, 0, latin, os.path.join(out_dir, "NotoSans-Medium-UI-subset.ttf"), True)
    build(a.latin_bold, 0, latin, os.path.join(out_dir, "NotoSans-Bold-UI-subset.ttf"), True)
    cjk = loc_chars() | ranges(
        (0x20, 0x7E), (0xA0, 0x24F), (0x370, 0x3FF), (0x400, 0x4FF), (0x2000, 0x206F), (0x20A0, 0x20CF),
        (0x2100, 0x214F), (0x2190, 0x21FF), (0x2212, 0x2212), (0x25A0, 0x25FF), (0x3000, 0x303F),
        (0x3130, 0x318F), (0xFF00, 0xFFEF),
    )
    build(a.cjk, a.cjk_index, cjk, os.path.join(out_dir, "NotoSansCJK-UI-subset.ttf"), True)
    arabic = ranges((0x20, 0x40), (0x600, 0x6FF), (0xFE70, 0xFEFF), (0x200C, 0x200F))
    build(a.arabic, 0, arabic, os.path.join(out_dir, "NotoSansArabic-UI-subset.ttf"), True)


if __name__ == "__main__":
    main()
