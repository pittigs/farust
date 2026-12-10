# Bundled UI fallback fonts (Phase 170)

The front end draws with the Forged Alliance install's fonts when they are there, else with
the 3×5 HUD glyph font. Neither has CJK or Arabic glyphs (and the 3×5 font lacks Polish and
Czech letters), so these three subsets are embedded
in the binary (`src/ui_kit.rs`, `include_bytes!`) and used for every character the primary
font lacks (Chinese, Korean, Arabic text entry; Latin Extended, Greek in the 3×5 fallback).

| File | Source | License | Contents |
| --- | --- | --- | --- |
| `NotoSans-UI-subset.ttf` | Noto Sans Regular | SIL OFL 1.1 (`OFL-NotoSans.txt`) | Latin-1, Latin Extended-A / B, Greek, Cyrillic |
| `NotoSansCJK-UI-subset.ttf` | Noto Sans CJK SC Regular | SIL OFL 1.1 (`OFL-NotoSansCJK.txt`) | every character of `data/loc/farust/*.lua`, Latin, Greek, Cyrillic, CJK punctuation, fullwidth forms, Hangul compatibility jamo; CFF outlines converted to TrueType quadratics |
| `NotoSansArabic-UI-subset.ttf` | Noto Sans Arabic Regular | SIL OFL 1.1 (`OFL-NotoSansArabic.txt`) | Arabic letters and digits, Presentation Forms-B |

The subsets are "Modified Versions" under the OFL; the Reserved Font Names are not used for
them as a product name. Regenerate after adding translated strings with
`python3 scripts/fonts/make_ui_fallback_fonts.py` (needs fontTools and the Noto fonts); a
test fails when a loc string has a character the bundled font lacks.

At runtime the game also looks for a TrueType CJK font on the system (Microsoft YaHei /
Malgun Gothic on Windows, WenQuanYi / Droid Sans Fallback on Linux) so that IME input outside
the bundled set still shows; `farust ui-audit` uses the bundled subsets only.
