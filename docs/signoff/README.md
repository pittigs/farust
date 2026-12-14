# Your sign-off checklist

Many phases are finished in code but wait for you to look, listen, play or decide. They are
all in one list now: `docs/signoff/checklist.toml`, about one hundred rows, each with the phase
it comes from, what to look at in one sentence, and how to get there.

## The short way: an evening in the game

```
farust signoff play                    # every open row that has a scene, one after the other
farust signoff play --group cybran     # only Cybran rows (or: nukes, combat, decision, 207, ...)
```

Each row opens the real game on a prepared scene (a firing line, a nuke landing, a building
going up, a normal skirmish start, ...) with a small panel at the top: what to look at, how,
and for a decision its options. You can play normally (move the camera, select, give orders).

| Key | What it does |
| --- | --- |
| F5 | **pass** (on a decision: type your pick in the note box, Enter) |
| F6 | **fail**: the F9 note box opens; type what is wrong, Enter |
| F7 | **waive**: type the reason, Enter |
| F8 | restart the row (watch a nuke or a death again) |
| Page Down / Page Up | skip to the next / back to the previous row |
| Home | open the row's reference image, if it has one |
| F9 | an ordinary playtest report, as always |
| Esc | the match menu; quitting it ends the session |

A fail or waive also files a normal F9 report (screenshot and replay) with the row id in front
of the note, so the follow-up phase sees exactly what you saw. Your verdicts are saved after
every key press, so you can stop at any time and continue later: the next `signoff play`
starts at the first row that is still open.

Reference images: only the new factions have committed pictures (our own art). For the four FA
factions there is none in the repo, because FA's art must not be committed: compare with the
original game, or with your own FA screenshots.

## Rows without a scene

Menus, listening, playing whole matches, installs and most decisions have no scene. See them
with:

```
farust signoff next                    # the first open row, in full
farust signoff list --group decision   # all decisions
farust signoff show p183-candidate     # one row
farust signoff set p183-candidate pass --note "keep the shipped fix"
farust signoff set p207-light-wash fail --note "too bright for 20 s"
farust signoff set p130-scaffold waive --note "not needed for 1.0"
```

## Where things are written

- Your verdicts go to `results.tsv` in the game's data folder (on Linux
  `~/.local/share/farust/signoff/results.tsv`), one line per verdict; the last line of a row
  counts. The checklist in the repo is not changed while you play.
- `farust signoff status` shows the counts per faction, area and kind.
- `farust signoff report --out docs/signoff/report.md` writes the fails, the decisions and the
  waivers as one Markdown page: that page becomes the follow-up phase.
- `farust signoff merge` copies your verdicts into `checklist.toml` when you want them in git.

## For whoever adds a phase

If a phase heading in `docs/PLAN.md` says it awaits the owner, add a row here.
`farust signoff check` (and the test `signoff::tests::checklist_covers_the_plan`) fails until
there is one. The field list is at the top of `checklist.toml`.
