# Phase 262 — Clean: the design language

Mockups: [index.html](index.html) (open it in a browser; it makes no network
requests). Token proposal: [clean.toml](../../../data/ui/clean.toml), not yet
loaded by the game. Audit script: [audit_tokens.py](audit_tokens.py).

"Like macOS" is read as a feel, not a copy: calm, consistent, content first,
and translucent only where it helps reading. No other product's assets,
icons, layouts or names are used.

## Looked at first

- Today's stills: `docs/phase179/modern_dock_glass_1280x720.png`,
  `docs/ui-snapshots/us/1280x800/` (`Main.png`, `Options_Network.png`,
  `Skirmish.png`, `MpLobby.png`, `HUD_Modern_Match.png`,
  `HUD_Modern_TeamShare.png`), `docs/phase172/after_human_us_1280x720.png`.
- Code: `src/hud.rs` (in-match HUD), `src/team_share_ui.rs` (Phase 195/260
  panel), `src/menu/` (shell, options, lobby, servers), `src/ui_kit.rs`
  (`pub mod theme`, the current Modern token consts), `src/colorblind.rs`
  (audited state and team palettes), `docs/ui-mockups/index.html` (the
  existing mockup page and its variant conventions).

What was seen, in short: the Phase 261 finishes change only border and top
line, fills sit at 85–87 % with no blur, and each panel has its own look.
The team panel works but must be opened and shows three lines per ally.

## The language

| Area | Rule |
| --- | --- |
| Spacing | 4 px grid; steps 4 / 8 / 12 / 16 / 24 / 32 only |
| Corners | Two radii: 10 px panels, 6 px controls. Nothing else |
| Type | Noto Sans. Three sizes: 15 title, 13 body, 11 small. Two weights: 400 and 600. Sentence case everywhere, also in headings and buttons |
| Surfaces | Neutral grey scale, no hue: app, panel, raised, hover, field, plus a hairline border at 9 % white |
| Accent | One accent only, for focus, selection and the primary action. Faction and team colours are content, not chrome |
| State | Good, warn, bad, ally and enemy each have a colour, an icon shape and a word. Colour is never the only signal |
| Shadow | Two levels: popover shadow, card shadow. In-match panels get a hairline and no shadow, so the field stays calm |
| Blur | One blur level, 18 px, behind translucent panels and popovers. It needs the Phase 263 pass; at LOW or without support the same panels render solid |
| Icons | One set: 20 px on a 40 px tile, 1.5 px line, primary text colour. Colour only when the icon carries state |
| Motion | 120 ms, and nothing moves with reduced motion on |

Numbers and economy values use tabular figures so columns do not jump.

### State stays readable without colour vision

The state set keeps the Okabe–Ito ordering that `src/colorblind.rs` already
audits (pairs at least 12 ΔE apart for state, 10 for teams). On top of the
colour each state has a shape: check in a circle for good, triangle for
warn, octagon for bad, filled dot for ally, hollow diamond for enemy. An
ally who stalls and an ally who asks also differ by shape and by word, not
only by colour. In the mockups, turn on the colour-blind check in your head:
strip, popover and notifications all still read correctly in grey.

### Dark first, light second

Dark is the design target because the game field is dark and bright. Light
keeps the same grid, radii, type and accent. Only the surface scale flips
to light greys, the border becomes 10 % black, and translucent panels use a
light tint at the same blur. State colours keep their shapes and words, so
a light panel never relies on a darker shade alone.

## The two variants in the mockups

- **Finish:** translucent (the target look; needs Phase 263 blur) against
  solid (the fallback and the LOW setting). The HUD screen shows both.
- **Accent:** A "Signal blue" `#4C9AFF` against B "Lagoon teal" `#2FB8A6`.
  Both pass 4.5:1 on the dark panel, and text on a filled accent uses the
  near-black `on_accent` (6.6:1 and 7.6:1). One is picked and the other is
  deleted from the token file; two accents do not ship.

Recommendation: solid-first layout with the translucent finish where Phase
263 proves the contrast, and accent A, because blue already reads as
"selected / link" in the current Modern theme, so players relearn less.
Accent B is the calmer pick and is closer to the mass colour, which is its
risk: teal can be misread as a resource colour.

## Audit: literals that bypass the tokens

Run from the repo root: `python3 docs/ui-mockups/clean/audit_tokens.py`.

**651 literals bypass the tokens today: 301 colours and 350 text sizes.**
`src/hud.rs` holds 283 (252 colours, 31 sizes); `src/menu/` holds 368
(49 colours, 319 sizes). Phases 264 and 265 bring this number to 0 for
their areas.

**Phase 264 update (2026-12-15).** The owner picked accent A (Signal
blue) and the translucent finish; the teal variant is deleted from
`data/ui/clean.toml`, and the game now loads the file
(`src/clean_tokens.rs`). Modern + finish `clean` is the Clean look and
the default. The audit for `src/hud.rs` is **0**; the `menu/` count
(368) is Phase 265. Stills: `docs/phase264/`.

How it was counted: occurrences, not distinct values. A colour is an RGBA
array literal with all four components in 0..=1. A size is a literal text
scale in a `draw_text` or `.text` call, or a literal pixel size in a
`body(..)` / `bold(..)` / `title(..)` call. Layout geometry and sizes
already named in `src/ui_kit.rs` are not counted, so 651 is a floor for
colour and text only, not for spacing.

## Choices open for the owner

1. Accent A (blue) or B (teal)?
2. Translucent as the target finish, with solid as fallback — or solid as
   the design and translucency only for popovers?
3. HUD dock: the merged centre dock in the mockup, or the split corners of
   today's layout restyled in Clean? (The mockup shows the merged dock.)
4. Team strip: always visible in team games, as mocked, or only when an
   ally stalls or asks?
5. Light theme: build it with Clean from the start, or dark only until the
   dark sign-off (Phase 268)?

Elements marked "needs real blur" in the page are the ones Phase 263 owns:
translucent HUD panels, the team popover and notifications over the field.
Everything else in the mockups is flat colour and can be built today.
