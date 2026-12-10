# farust modding guide

farust plays Supreme Commander: Forged Alliance from your own install and can be extended
with **mods made of data files** — no engine code, no Lua runs. This site is everything a
modder needs; you never have to read the engine's source.

| You want to … | Read |
|---|---|
| set up, make a first mod, enable it | [Getting started](getting-started.md) |
| give units new abilities: buffs, auras, shields, teleport, enhancement weapons | [Ability mods](ability-mods.md) |
| add a game mode (king of the hill, survival variants) | [Game modes](game-modes.md) |
| ship maps and missions / challenges | [Missions and map packs](missions-and-maps.md) |
| ship a whole new faction | [Faction kit](faction-kit.md) |
| check, package and publish a mod | [Publishing](publishing.md) |
| look up a keyword or key | the generated [reference](reference/mission-dsl.md) |

The reference pages are generated from the engine's own tables (`farust modding-ref --write`)
and a test fails when they fall behind, so they always match the `farust` binary built from
the same source.

Example mods live in the source tree under `examples/mods/` (`rally_banner` — abilities,
`frontier_modes` — game modes, `frontier_ops` — a map and a mission) and
`examples/factions/sporeling` (a faction). You do not need them to follow this guide.

## Elsewhere in the repository

This guide covers data mods only. For the rest, follow the links (they open the repository):

- [docs/README.md](https://github.com/pittigs/farust/blob/main/docs/README.md) — index of all documentation; [COMMANDS.md](https://github.com/pittigs/farust/blob/main/docs/COMMANDS.md) — every
  command by topic; [SETTINGS.md](https://github.com/pittigs/farust/blob/main/docs/SETTINGS.md) — `settings.ini` keys and `FARUST_*` variables
  (e.g. `FARUST_MODS_DIR`).
- [TRANSLATING.md](https://github.com/pittigs/farust/blob/main/docs/TRANSLATING.md) — translating the engine's own menu / HUD strings (a mod's
  unit names go in its `loc/` folder, see the faction kit).
- [CONTRIBUTING.md](https://github.com/pittigs/farust/blob/main/CONTRIBUTING.md) and [ARCHITECTURE.md](https://github.com/pittigs/farust/blob/main/docs/ARCHITECTURE.md) — when an
  ability needs engine code (new sim mechanics are not data).
- [FACTIONS.md](https://github.com/pittigs/farust/blob/main/docs/FACTIONS.md), [art/PIPELINE.md](https://github.com/pittigs/farust/blob/main/docs/art/PIPELINE.md) — faction design and the art
  pipeline behind content packages.

## Building this site

```sh
cargo install mdbook          # once
mdbook build docs/modding     # → target/modding-book/index.html
```
