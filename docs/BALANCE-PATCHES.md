# Making a balance patch

Balance in Frontier Rift is meant to move with real player data, a little at a time. AI-vs-AI
win rates are only the first gate. A **balance patch** is a small data directory that can be
reviewed, tested, run as one arm of a ladder season, and later adopted into the default rules.
`farust balance-patch` (Phase 118) runs every check with one command and writes the release
notes.

## 1. What a patch is

A patch is one directory named `<id>-v<version>`, for example
`balance/patches/striker-hp-v1.0.0/`:

```text
patch.toml           manifest: what, why, gates, evidence
mod_info.lua         ruleset identity: uid = "balance-<id>", version = the patch version
units/UEL0201_unit.bp
```

Each `.bp` file is a **merge patch** in the normal mod format. It lists only the values that
change:

```lua
UnitBlueprint {
    Merge = true,
    BlueprintId = "UEL0201",
    Defense = { Health = 330, MaxHealth = 330 },
    Weapon = { { Damage = 26 } },          -- weapon 1; use { {}, { ... } } for weapon 2
}
```

Allowed tables: `Weapon`, `Defense`, `Economy`, `Physics`, `Air`, `Intel`, `Veteran`,
`Wreckage`, `Transport`, `Enhancements`. A patch can't add or replace units, edit
categories, or ship faction or buff files. Put those in a mod.

Because the directory is a mod, a game can load it with `--mod <dir>`. Every replay of such
a game records the patch's name, uid, version and content hash. A replay recorded with the
patch needs the same directory to play back. Replays without it are unaffected. **Once a
patch has been played, never edit it.** A change is a new version in a new directory
(`-v1.1.0`), so old replays still find the data they were recorded with.

## 2. Create one

```sh
farust balance-patch new striker-hp            # balance/patches/striker-hp-v1.0.0/
```

Fill in `patch.toml`:

```toml
[patch]
id = "striker-hp"
version = "1.0.0"
title = "MA12 Striker health +10 %"
base_rules = 31            # the sim rules version you tested against (farust version)
status = "proposed"        # sample | proposed | ab-test | adopted | withdrawn
summary = "One paragraph for the release notes."
season = ""                # the ladder season that runs it, once it does

[[changelog]]              # one or more; together they must name every changed unit
units = ["UEL0201"]
kind = "buff"              # buff | nerf | change | fix
text = "MA12 Striker: health 300 → 330."
reason = "Why: the evidence below."

[gates]
factions = ["uef"]         # whose pairings to self-play (default: owners of changed units)
vs = []                    # opponents (default: every other faction)
maps = "SCMP_012,SCMP_013,SCMP_016,SCMP_019,SCMP_023"
seeds = "1-4"              # 5 maps x 4 seeds x 2 sides = 40 games per pairing
ai_seeds = "1-2"           # tuned hard vs hard52 check
max_ticks = 36000
max_worsen = 10            # points a pairing may move further from 50 %, or 2 standard
                           # errors of the difference if the games are too few
ai_check = true
max_ai_drop = 10           # points of score the tuned AI may lose vs hard52, or 2 standard
                           # errors of the difference if the games are too few (24: ~26)

[[gates.expect]]           # optional: the direction you intend
faction = "uef"
vs = "cybran"
direction = "up"           # up | down
# tolerance = 5            # points; default = 2 standard errors of the difference

[[evidence]]               # what the patch is based on
kind = "ladder"            # ladder | playtest | selfplay | note
season = "2027-s1"
arm = "B"
file = "results/2027-s1.results"
cite = "Season 1 arm B, 1 200 games"
```

`base_mods = ["content/farust-content"]` in `[patch]` loads mods (for example the content
factions) on both sides of the comparison before the patch is applied.

## 3. Run the pipeline

```sh
farust balance-patch run balance/patches/striker-hp-v1.0.0              # FA install
farust balance-patch run balance/patches/striker-hp-v1.0.0 --synthetic  # no FA data (CI)
farust balance-patch validate balance/patches/striker-hp-v1.0.0         # stage 1 only, instant
```

The stages:

1. **Validate.** Checks the manifest, the directory name and the `mod_info.lua` identity.
   `base_rules` must equal this build's rules version. The data must be merge-only and touch
   balance tables only. Then the data diff is computed: every changed value, old → new,
   including units changed through faction re-skins. The changelog must cover exactly the
   changed units.
2. **Harness** (Phase 97). The parity harness runs on the changed units before and after
   the patch. No unit may leave DPS / TTK parity or gain a suspected engine bug. A
   representative duel may not flip away from the reference. The measured before → after
   values go into the notes.
3. **Tuner check** (Phase 79). Self-play on the stock rules and on the patched rules, with
   the same maps and seeds, gives each pairing's win rate before and after. Then the tuned
   `hard` AI plays its tuner anchor `hard52` (mirror factions) under both rule sets: a
   patch that breaks the AI's tuning shows up there. The games are also written as a
   self-play A / B season (`ab-selfplay.results`).
4. **Release notes.** The run writes `release-notes.md`, `report.json` and
   `ab-selfplay.results` to `target/balance-patch/<dir>/` (or `--out DIR`). The notes hold
   the changelog, the data diff, the measured values, the self-play table, the cited
   evidence (ladder results are summed up per arm), every gate, and the compatibility and
   adoption checklist.

The command fails (exit code 1) when any gate fails. The notes are still written and mark
which gate failed. Flags `--seeds`, `--ai-seeds`, `--maps`, `--max-ticks` and `--threads`
override the manifest for a quicker or larger run.

How to read the numbers: 40 games per pairing have a standard error of about 8 points. A
gate result near its limit is a reason to play more seeds, not proof. Self-play shows what
the *AI* does with the change, and the AI is not a player.

## 4. Ladder seasons (A / B)

A season file (`balance/seasons/<id>.toml`) splits ladder matches between arms:

```toml
[season]
id = "2027-s1"
title = "Striker health test"
base_rules = 31
status = "planned"

[[arm]]
name = "A"                 # control: stock rules (one arm must have no patches)
share = 50
patches = []

[[arm]]
name = "B"
share = 50
patches = ["balance/patches/striker-hp-v1.0.0"]
```

Each match's arm depends only on the season id and the match id
(`farust balance-patch season FILE --arm-of MATCH_ID`), so the matchmaker, every player and
the results export all agree on it. Results are one line per match:

```text
season=2027-s1 arm=B match=4711 map=SCMP_009 factions=uef,cybran winner=0
```

`farust balance-patch season FILE RESULTS...` prints each pairing's win rate per arm and
the difference B − A with its standard error. A later patch cites the file as `[[evidence]]
kind = "ladder"`. Its release notes then show the per-arm table.

**Not wired yet:** the rendezvous matchmaker does not assign arms or load arm patches, and
its `matches.log` records neither arm nor factions. Until it does, season results come from
playtests or manual exports in the format above.

## 5. Adopting a patch

A patch with `status = "adopted"` must cite player evidence (`ladder` or `playtest`).
Making it part of the default rules is a rules change (CONTRIBUTING.md §5): bump
`RULES_VERSION`, add the legacy entry, re-baseline the golden hashes, and copy the release
notes into `docs/CHANGELOG.md`. The patch directory stays in the repository, because
replays of its A / B arm still need it.

## The sample

`balance/samples/sample-striker-v1.0.0` (MA12 Striker health 300 → 330) is a worked
example. It is **not** part of the shipped balance. It runs through the whole pipeline in
CI on synthetic blueprints (`.github/workflows/balance-patch.yml`) and locally on the FA
install. `balance/seasons/sample-season.toml` is its example season.
