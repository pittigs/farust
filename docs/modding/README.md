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

## Building this site

```sh
cargo install mdbook          # once
mdbook build docs/modding     # → target/modding-book/index.html
```
