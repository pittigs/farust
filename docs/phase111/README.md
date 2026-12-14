# Phase 111 snapshots

English (`us`) and German (`de`) at 1280x800 (Steam Deck) and 1920x1080, FA fonts and data
from the local install, lossless RGBA. `FARUST_SNAPSHOT_PAD` makes the pad the last input
(button glyphs instead of keyboard hints); `,shapes` draws the plain-geometry face buttons
(cross / circle / square / triangle) instead of the A / B / X / Y letter circles.

- `menu_hints_*`: main menu with the pad prompt bar (`FARUST_SNAPSHOT_PAD=hints farust menu
  --size WxH --snapshot OUT.png`).
- `keys_gamepad_*`: Options > Key bindings > Gamepad, the pad bindings tab
  (`FARUST_SNAPSHOT_PAD=gamepad`); the prompt bar takes the header subtitle's place.
- `osk_*`: the on-screen keyboard over the Keys search field (`FARUST_SNAPSHOT_PAD=osk
  farust menu --screen keys`): QWERTY (us), QWERTZ with ä ö ü ß (de), Cyrillic ЙЦУКЕН with
  shape glyphs (`osk_ru_shapes_1280x800`), and Chinese (`osk_cn_1280x800`), where the note
  sends the player to the system input method or the Steam keyboard.
- `radial_*`: the build radial (hold X) over a match with the commander selected
  (`FARUST_SNAPSHOT_PAD=radial farust play --size WxH --snapshot OUT.png`);
  `orders_us_shapes_1280x800`: the order radial (hold Y).
- `overlay_*`: the F1 / Back overlay in its gamepad version (`FARUST_SNAPSHOT_PAD=overlay`).

`FARUST_LANG=us` / `de` picks the language; `FARUST_FIXED_TIME=10` pins the shader clock.
