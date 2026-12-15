# Phase 265 snapshots

Main menu, options (graphics and network tabs), skirmish setup, the
multiplayer lobby and the community-servers page in the Clean look
(Modern + finish `clean`, the default), at 1280x720 and 1920x1080,
in English:

```sh
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen main --size 1280x720 --snapshot docs/phase265/main_1280x720.png
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen options --size 1280x720 --snapshot docs/phase265/options_1280x720.png
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen options --tab network --size 1920x1080 \
  --snapshot docs/phase265/options_network_1920x1080.png
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen skirmish --size 1920x1080 --snapshot docs/phase265/skirmish_1920x1080.png
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen mp-lobby --size 1280x720 --snapshot docs/phase265/lobby_1280x720.png
FARUST_LANG=us FARUST_HUD_FINISH=clean ./target/release/farust menu \
  --screen servers --size 1280x720 --snapshot docs/phase265/network_1280x720.png
```

(every screen also at the other size, same pattern.)

What to look for: dark neutral rounded panels with a hairline border,
one Signal-blue accent (primary action, active tab and row, focus),
sentence case, the options sidebar with its search field on top, pill
switches and blue sliders from the one widget kit, and the server
state line under the network fields (`Server: not checked yet` in a
snapshot — snapshots and tests never probe; the live menu probes the
configured server once when the network tab is shown).

Looked at by eye on 2026-12-15: no clipped or overlapping text on the
five screens at either size. The servers snapshot lists no servers
(the snapshot state loads no user list); the audit fixture covers the
filled list. The skirmish map title and the lobby rating line keep
their content capitals (map names and rating readouts, not chrome).
