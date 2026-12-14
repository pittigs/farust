# Bundled UI fonts (Phase 170, interface font 2026-12-14)

The interface draws with Noto Sans by default (`ui_font=noto`): Regular for body text, Bold
for bold labels, Medium for titles. `ui_font=fa` and the Classic theme draw with the Forged
Alliance install's fonts (Arial, Arial Bold, zeroes_3) when the install has them, and with
Noto Sans when it does not. Nothing from the FA install is copied into the repository.

None of these faces has CJK or Arabic glyphs, so two more subsets are embedded and used for
every character the primary font lacks (Chinese, Korean, Arabic text entry). All files are
embedded in the binary (`src/ui_kit/glyphs.rs`, `include_bytes!`).

| File | Source | License | Contents |
| --- | --- | --- | --- |
| `NotoSans-UI-subset.ttf` | Noto Sans Regular | SIL OFL 1.1 (`OFL-NotoSans.txt`) | Latin-1, Latin Extended-A / B, Greek, Cyrillic, general punctuation, € |
| `NotoSans-Medium-UI-subset.ttf` | Noto Sans Medium | SIL OFL 1.1 (`OFL-NotoSans.txt`) | the same characters as the Regular subset |
| `NotoSans-Bold-UI-subset.ttf` | Noto Sans Bold | SIL OFL 1.1 (`OFL-NotoSans.txt`) | the same characters as the Regular subset |
| `NotoSansCJK-UI-subset.ttf` | Noto Sans CJK SC Regular | SIL OFL 1.1 (`OFL-NotoSansCJK.txt`) | every character of `data/loc/farust/*.lua`, Latin, Greek, Cyrillic, CJK punctuation, fullwidth forms, Hangul compatibility jamo; CFF outlines converted to TrueType quadratics |
| `NotoSansArabic-UI-subset.ttf` | Noto Sans Arabic Regular | SIL OFL 1.1 (`OFL-NotoSansArabic.txt`) | Arabic letters and digits, Presentation Forms-B |

Source of the Noto Sans weights: the Noto Sans 2.x static TrueType files of the Linux
distribution package (`/usr/share/fonts/noto/NotoSans-{Regular,Medium,Bold}.ttf`, Arch
`noto-fonts`; upstream <https://github.com/notofonts/latin-greek-cyrillic>, Copyright 2022 The
Noto Project Authors). The Noto Sans family has no static SemiBold in that package; Bold
(700) carries the bold role and Medium (500) the titles.

The subsets are "Modified Versions" under the OFL (characters removed, hinting and layout
tables dropped); the Reserved Font Names are not used for them as a product name. Regenerate
after adding translated strings with `python3 scripts/fonts/make_ui_fallback_fonts.py` (needs
fontTools and the Noto fonts); a test fails when a loc string has a character the bundled
fonts lack.

The default figures of Noto Sans are tabular (every digit 572 units wide), so numbers in the
economy bar and tables line up without an OpenType feature.

At runtime the game also looks for a TrueType CJK font on the system (Microsoft YaHei /
Malgun Gothic on Windows, WenQuanYi / Droid Sans Fallback on Linux) so that IME input outside
the bundled set still shows; `farust ui-audit` uses the bundled subsets only.
