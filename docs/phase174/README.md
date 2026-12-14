# Phase 174 snapshots

English (`us`) and German (`de`) at 1280x720 and 1920x1080, FA fonts and data from the
local install, lossless RGBA.

- `keys_*`: Keys screen II (`farust menu --screen keys --size WxH --snapshot OUT.png`):
  search field, CONFLICTS ONLY, preset dropdown, context tabs, localized key caps. The
  profile used for the shots binds `F9` twice (quick load and the playtest report), so one
  conflict shows in red and the preset reads "Custom".
- `options_interface_*`: Options > Interface with the new First-Time Hints switch and the
  Hints Already Shown / SHOW AGAIN row (`--screen options --tab interface`).
- `overlay_*`: the F1 hotkey overlay in a match (`FARUST_SNAPSHOT_HELP=overlay farust play
  --size WxH --snapshot OUT.png`); 1920x1080 fits all 130 actions, 1280x720 scrolls.
- `hint_*`: the adjacency first-time hint card (`FARUST_SNAPSHOT_HELP=hint:adjacency`).

`FARUST_LANG=us` / `de` picks the language; `FARUST_FIXED_TIME=10` pins the shader clock.
