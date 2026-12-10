# Getting started

## What you need

- The `farust` binary. From a source checkout: `cargo build --release`, then use
  `target/release/farust` (this guide writes `farust`; use the path to your binary).
- A Supreme Commander: Forged Alliance install. farust reads the original units, maps and art
  from it and never changes it. `farust platform` shows which install is used (the line marked
  `[x]`, or `FA_PATH=/path/to/game` to pick one). Every command below that takes `[GAME_DIR]`
  finds it automatically.
- A text editor. Mod files are plain text (UTF-8).

## What a mod is

A mod is a folder. farust reads only data from it:

```text
my_mod/
  mod_info.lua                  identity: name, uid, version, author, description
  units/<ID>/<ID>_unit.bp       new or changed units   (FA blueprint syntax)
  units/<anything>/*.bp         BuffBlueprint files     (named buffs)
  modes/*.farust-mode           game modes
  missions/*.farust-mission     missions and challenges
  maps/<MAP_ID>/                maps (FA map folders)
  factions/…, loc/…             whole factions, unit names (see the faction kit)
```

Everything is optional; a mod with only `mod_info.lua` and one `.bp` file is a valid mod.
The full list of folders and `mod_info.lua` keys is in the
[manifest reference](reference/mod-manifest.md).

`mod_info.lua` looks like Lua but is only read as `key = value` lines:

```lua
name = "Heavy Tanks"
uid = "heavy-tanks"          -- lower-case letters, digits, . _ - ; never change it after publishing
version = "1.0.0"
author = "Your Name"
description = "UEF tanks with more armour."
```

## Blueprints in one minute

Units are FA `UnitBlueprint { … }` tables: `Key = value` pairs, nested tables in `{ }`,
strings in `'…'` or `"…"`, lists like `{ 'A', 'B' }`, comments start with `--`.

To **change** an existing unit, name its blueprint id and set `Merge = true`: only the keys
you write change, everything else stays as in the game.

```lua
-- units/UEL0201/UEL0201_unit.bp : UEF Striker (T1 tank) gets more health
UnitBlueprint {
    Merge = true,
    BlueprintId = 'UEL0201',
    Defense = { MaxHealth = 450 },
}
```

Find blueprint ids with `farust roster --faction uef` (every playable unit with its id, tier
and name) or `farust units --search "medium tank"` (searches the description), and look at a
unit's stats and weapon labels with `farust unit UEL0201` (FA units only). Inside `Weapon = { … }` a merge goes by position: the
first table changes the unit's first weapon, and so on.

To **add** a unit, give it a new id (convention: 3 letters + 4 digits, e.g. `RBL0101`, or
`<faction>_<name>`) and leave `Merge` out. See [Ability mods](ability-mods.md) for a complete
new unit.

## Try a mod without installing it

`--mod DIR` (repeatable, before or after the command) loads a mod for that one run, in every
command that loads the game's units, maps or modes — `skirmish`, `mission`, `mission-lint`,
`challenge`, `modes`, `maps`, `roster`, `factions`, `host`, the menu. (`unit` / `units` read
only Forged Alliance's own archive; for a mod unit use `farust --mod DIR roster --faction uef`
or the sandbox in [Ability mods](ability-mods.md).) `skirmish` prints a
`mod: <name> v<version> (<uid>) #<hash>` line, so you can see it took effect.

```sh
farust mod check my_mod                                   # static checks (errors, typos)
farust --mod my_mod skirmish SCMP_007 --factions uef,cybran --ai hard,hard --quiet --built
```

`skirmish` plays a full AI-vs-AI match headless and prints the result, what each army built
and a state hash. `SCMP_007` is a 2-player FA map; `farust maps` lists all maps.

## Install and enable a mod

Installed mods live in the **mods folder** (`farust mods` prints it; usually
`~/.local/share/farust/mods/` on Linux; `FARUST_MODS_DIR` overrides it). Copy your folder
there, then:

```sh
farust mods                      # list installed mods
farust mods enable my_mod        # enable (by folder name, uid or path); saved in settings.ini
farust mods disable my_mod
farust mods conflicts            # two enabled mods changing the same unit
```

Enabled mods apply to every game you play (menu, skirmish, multiplayer). In a multiplayer
lobby the host's mods are sent to players who do not have them, so everybody plays the same
data.

## Next

- [Ability mods](ability-mods.md) — the walkthrough most modders want.
- [Publishing](publishing.md) — share your mod.
- [CLI reference](reference/cli.md) — every command a modder uses.
