#!/usr/bin/env python3
"""Phase 262 audit: literal colours and text sizes in src/hud.rs and src/menu/
that bypass the theme tokens (src/ui_kit.rs `pub mod theme`).

Counted, per file, as occurrences (not distinct values):
- colours: an RGBA array literal `[r, g, b, a]` where every component is in
  0..=1 (the shape used for `[f32; 4]` colours in this code base). Coordinate
  or rect arrays with a component > 1 are not colours and are not counted.
- sizes: (a) a literal numeric text-scale argument in a `draw_text` / `.text`
  / `.text_visual` / `push_hud_text` call in hud.rs, and (b) a literal pixel
  size in a `body(..)` / `bold(..)` / `title(..)` TextStyle helper call
  (the menu screens' text entry point).

Not counted: layout geometry (rect x/y/w/h), spacing constants, and sizes
already named in ui_kit.rs. Run from the repo root:

    python3 docs/ui-mockups/clean/audit_tokens.py
"""
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[3]
FILES = [ROOT / "src/hud.rs"] + sorted((ROOT / "src/menu").glob("*.rs"))

COLOUR = re.compile(
    r"\[\s*(\d*\.\d+|\d+)\s*,\s*(\d*\.\d+|\d+)\s*,"
    r"\s*(\d*\.\d+|\d+)\s*,\s*(\d*\.\d+|\d+)\s*\]"
)
CALL = re.compile(r"(?:draw_text|\.text|\.text_visual|push_hud_text)\s*\((.*?)\)", re.S)
STYLE_PX = re.compile(r"\b(?:body|bold|title)\(\s*(\d+(?:\.\d+)?)\s*\)")


def scale_args(text):
    n = 0
    for m in CALL.finditer(text):
        parts, depth, cur = [], 0, ""
        for ch in m.group(1):
            if ch in "([{":
                depth += 1
            if ch in ")]}":
                depth -= 1
            if ch == "," and depth == 0:
                parts.append(cur)
                cur = ""
            else:
                cur += ch
        parts.append(cur)
        for p in parts:
            p = p.strip()
            if re.fullmatch(r"\d+\.\d+", p) and 0.5 <= float(p) <= 4.0:
                n += 1
                break
    return n


def main():
    tc = ts = 0
    for f in FILES:
        text = f.read_text()
        colours = sum(
            1 for m in COLOUR.finditer(text) if all(0 <= float(v) <= 1 for v in m.groups())
        )
        sizes = scale_args(text) + len(STYLE_PX.findall(text))
        tc += colours
        ts += sizes
        print(f"{f.relative_to(ROOT)}: colours={colours} sizes={sizes} total={colours + sizes}")
    print(f"TOTAL colours={tc} sizes={ts} total={tc + ts} files={len(FILES)}")


if __name__ == "__main__":
    main()
