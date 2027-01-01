# Frontier Rift documentation index

Frontier Rift is the game; **farust** is the engine it runs on, and the name of this
repository, the binary and every command (`farust …`). Everything in `docs/` (and the few
guides elsewhere in the repository) is grouped below by who it is for. Start at the
[project README](../README.md); to play, you need your own install of Supreme Commander:
Forged Alliance (see [Getting the game data in](../README.md#getting-the-game-data-in)).

## Players

- [COMMANDS.md](COMMANDS.md) — command reference by topic (play, replays, multiplayer, mods, diagnostics).
- [SETTINGS.md](SETTINGS.md) — every Options setting, `settings.ini` key and `FARUST_*` environment variable.
- [PLAYTEST.md](PLAYTEST.md) — filing a problem report with F9 during a match.
- [TWO-MACHINES.md](TWO-MACHINES.md) — playing and checking lockstep matches between two computers.
- [STEAM.md](STEAM.md) — the optional Steam build (lobbies, invites, relay) and its licensing.
- [CHANGELOG.md](CHANGELOG.md) — what changed, grouped by sim rules version (also the in-game PATCH NOTES).

## Modders and content authors

- [FACTIONS.md](FACTIONS.md) — design of the three original factions: mechanics, rosters, balance bands.
- [ART_STYLE.md](ART_STYLE.md) — art, animation, VFX, UI and audio direction for the original factions.
- [art/PIPELINE.md](art/PIPELINE.md) — how original art gets from Blender into a `farust-content` package.
- [../content/farust-content/README.md](../content/farust-content/README.md) — the shipped content package and the `farust asset` commands.
- [modding/README.md](modding/README.md) — **the modding guide and SDK**: getting started, ability
  mods, game modes, missions and map packs, the [faction kit](modding/faction-kit.md), publishing,
  and the generated [reference](modding/reference/mission-dsl.md) (mission DSL, mode files, mod
  manifest, blueprint extensions, abilities, modder CLI). Built as a site with
  `mdbook build docs/modding`.
- [../examples/mods/](../examples/mods/) — example mods: `rally_banner` (abilities), `frontier_modes`
  (game modes), `frontier_ops` (map + mission), `heavy_strikers` (blueprint override);
  [../examples/factions/sporeling/](../examples/factions/sporeling/) — an example faction mod.

## Contributors

- [../CONTRIBUTING.md](../CONTRIBUTING.md) — setup, tests without game data, determinism rules, rules changes, commits and PRs.
- [ARCHITECTURE.md](ARCHITECTURE.md) — module map, one tick end to end, where determinism is enforced.
- [GOOD-FIRST-ISSUES.md](GOOD-FIRST-ISSUES.md) — small scoped starter tasks; [good-first-issue-labels.yml](good-first-issue-labels.yml) — the label set.
- [RELEASE.md](RELEASE.md) — the release pipeline and the 1.0 checklist.
- [BALANCE-PATCHES.md](BALANCE-PATCHES.md) — making a balance patch: data + changelog, parity harness and self-play gates, release notes, A / B ladder seasons (Phase 118).
- [../tests/golden-hashes.txt](../tests/golden-hashes.txt) — the pinned golden hashes (edit with `scripts/golden-rebaseline.sh`).
- [PERF-BUDGET.md](PERF-BUDGET.md) — Phase 120 multi-scene performance & memory budget gates, baseline refresh (`scripts/perf-budget-rebaseline.sh`), cold start, and bisect bot (`scripts/perf-bisect.sh`).

## Design and planning

- [PLAN.md](PLAN.md) — history of the phases with each one's exit check and status; open work is in [GitHub issues](https://github.com/pittigs/farust/issues).
- [HISTORY.md](HISTORY.md) — the README's former step-by-step build notes (historical).
- [UI-PARITY.md](UI-PARITY.md) — checklist of Forged Alliance's in-match interface behaviour (Phase 100).
- [REFERENCE-SHOTS.md](REFERENCE-SHOTS.md) — FA reference screenshots for side-by-side comparison (Phase 148).

## Phase notes and evidence

Working notes, issue inventories and before/after renders kept as evidence for specific phases.

- [HUD-ISSUES.md](HUD-ISSUES.md) — in-game HUD issue list (Phase 142).
- [AUDIO-ISSUES.md](AUDIO-ISSUES.md) — sound-in-play inventory (Phase 150).
- [phase142/README.md](phase142/README.md), [phase144/README.md](phase144/README.md),
  [phase149/README.md](phase149/README.md), [phase154/README.md](phase154/README.md),
  [phase156/README.md](phase156/README.md) — notes for those phases.
- `phase139/`, `phase140/`, `phase141/`, `phase145/`, `phase146/`, `phase159/`, `phase162/` —
  render evidence (ground contact, readability, strategic zoom, adjacency, terrain light,
  visual defects, adjacency cables); described in the matching PLAN.md phase.
- `balance/` — raw JSON / text results of the faction balance runs (Phases 124–127).
