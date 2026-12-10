# Frontier Rift branding

Logo "B2 / Horizon", chosen by the owner on 2026-12-10: a planet's edge with a
rift of light rising from it, the name in Michroma, and the genre line in Chakra Petch.

| File | Use |
| --- | --- |
| `logo.svg`, `logo.png` | stacked logo for dark backgrounds (transparent) |
| `logo-on-light.svg` | stacked logo for light backgrounds |
| `logo-on-dark-bg.svg` | stacked logo with its own dark background |
| `logo-horizontal.svg` | emblem left, name right (headers, menu bars) |
| `emblem.svg` | the round emblem alone (app icon master, ≥ 64 px) |
| `emblem-small.svg` | simplified emblem for 16–48 px (no stars, no blur, thicker lines) |
| `banner.svg`, `banner.png` | 1280×640 README / GitHub social preview / homepage banner |
| `icons/icon-N.png`, `icons/frontier-rift.ico` | app icons 16–1024 px and a Windows .ico |
| `ui/menu-emblem-192.png` | the emblem the main menu draws next to the title |

In the game (Phase 166): `src/branding.rs` embeds `icons/icon-64.png` as the window icon of
every game window and `ui/menu-emblem-192.png` for the main menu; `build.rs` puts
`icons/frontier-rift.ico` into `farust.exe` on Windows; the Linux packages (AppImage, Flatpak)
install `emblem.svg` plus the hicolor PNG sizes 16–512 as `eu.frontierrift.FrontierRift`.

All text is converted to outlines, so the SVGs need no installed font.
Regenerate everything with `python3 scripts/branding/make_logo.py`, which needs fontTools,
rsvg-convert and ImageMagick.

Branding rules:
- "farust" is the engine. It belongs only in About, `farust version` and the developer
  docs, never in the logo.
- "Supreme Commander" and "Forged Alliance" may be used only descriptively ("Requires your own
  copy of Supreme Commander: Forged Alliance"), never as part of the name or logo.

Fonts: Michroma and Chakra Petch, both SIL Open Font License 1.1 (`fonts/OFL-*.txt`).
