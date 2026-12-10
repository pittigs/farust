# U-35 — HUD text through the font fallback chain

`farust play SCMP_009 --snapshot-human --snapshot-ticks 900 --snapshot-select --size 1920x1080`
with `FARUST_FIXED_TIME=10`, `FARUST_LANG=cn|kr|ru` and `FARUST_UI_THEME=modern|classic`
(local FA install, so the HUD uses the FA TrueType atlas plus the fallback chain).

- `before_{modern,classic}_cn_1920x1080.png`: before the fix, every Chinese character of the
  HUD (build tabs, unit view, economy labels) is drawn as `?`; Korean looked the same.
- `after_{modern,classic}_{cn,kr,ru}_1920x1080.png`: the same frames with the fix. Russian was
  already drawn by the FA atlas with an install; without one (3×5 font) Cyrillic used to be
  blank and is now drawn as capitals in the 3×5 cell (covered by tests, not by these images).

English snapshots are byte-identical before and after. There is no Arabic loc table, so the
HUD has no right-to-left text to show.
