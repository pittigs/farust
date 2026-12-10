# Phase 168 snapshots

- `before/`, `after/`: `farust menu --screen skirmish --size WxH --snapshot` with
  `FARUST_LANG=us` / `de`, FA fonts and maps from the local install. Before = commit
  `e12d20e` (the lobby is English on the German screen: `SELECT MAP`, `START GAME`, the hint
  line, column headers); after = this phase (every string through `loc`).
  1280×720 and 1920×1080 are lossless RGBA (H-35); the 2560×1440 pair is in `archive216/`
  as 216-colour archive copies made with `farust snapshot-archive`.
- `findings/`: one `farust ui-audit` finding per `docs/UI-ISSUES.md` row (fallback font,
  1280×720, the box outlined in magenta); `U-26` is a crop of a Korean main-menu snapshot.
