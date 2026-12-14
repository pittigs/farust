# Publishing

There are two ways to ship a mod. Pick by what the mod contains:

| Your mod has … | Ship it as | Tools |
|---|---|---|
| only `mod_info.lua` and `.bp` files (unit changes, new units, buffs, abilities) | a **mod index** entry | `farust mod publish / search / info / install` |
| also modes, missions, maps, art, sounds, strings (anything besides `.bp`) | a **content package** (`.farc` file) | `farust asset pack / check / bundle / install` |

(A `mod publish` bundle and the lobby's automatic mod transfer carry `mod_info.lua` and the
`.bp` files only. Maps travel through the lobby on their own; modes travel in the match
handshake.)

## Before you ship

1. `farust mod check DIR` → `0 error(s)`; fix warnings.
2. Test it: `farust mod sandbox DIR UNIT …` (abilities), `farust --mod DIR skirmish …`,
   `mode-lint` / `mission-lint --run` / `map-lint` for modes, missions, maps.
3. `mod_info.lua`: a stable `uid` (lower-case letters, digits, `.` `_` `-`, at most 64
   characters — it is how everybody refers to your mod), a `version` (`1.0.0`), `author`,
   `description`. Declare other mods you need:

   ```lua
   dependencies = { "base-pack ^1.0" }   -- must be enabled before yours, version 1.x
   conflicts = { "old-banner" }          -- must not be enabled together with yours
   ```

   Requirements: `^1.2` (1.2 or later 1.x), `~1.2` (1.2.x), `>=1.0, <2`, `=1.2.3`, `*`.

## A: the mod index

The mod index lives on a **rendezvous server** (the same server that runs lobbies). Publishing
uploads your mod as a hash-verified bundle; players find and install it with dependencies.

### Rehearse on your own machine first

Run a private index in a second terminal (nothing leaves your machine):

```sh
farust rendezvous 127.0.0.1:15999 --mods-dir ./test-index/mods \
    --ratings-dir ./test-index/ratings --replay-dir ./test-index/replays
```

(The `--ratings-dir` / `--replay-dir` options keep the test server's publisher names and
replays in the test folder instead of your farust data folder. Stop the server with Ctrl+C
when you are done; delete `./test-index` to start over.)

Then, in the first terminal:

```sh
farust mod publish my_mod --name YOUR_NAME --rendezvous 127.0.0.1:15999
farust mod search --rendezvous 127.0.0.1:15999
farust mod info my-mod-uid --rendezvous 127.0.0.1:15999
farust mod install my-mod-uid --mods-dir ./test-install --rendezvous 127.0.0.1:15999
```

`publish` prints the **index entry**: uid, version, name, author, publisher, description, file
count, bundle size, downloads and the first 16 hex digits of the bundle's SHA-256, e.g.

```text
published to 127.0.0.1:15999:
field-medic-rig 1.0.0  "Field Medic Rig"  by Your Name (published by YOUR_NAME)
    A UEF support unit with a healing aura and three enhancements.
    3 file(s), 4061 bytes, 0 download(s), sha256 0d20e034a04e276e
```

Publishing the same content again is a no-op; different content under the same version is
refused. `install` resolves dependencies, downloads, verifies the SHA-256 and the
content hash, and writes `./test-install/<uid>/` with a `.farust-index` marker file (so a later
`install` may update that folder; a folder without the marker — one you made by hand — is never
overwritten). Check that the installed copy works: `farust mod check ./test-install/<uid>` and
`farust --mod ./test-install/<uid> …`. `--enable` (and the `farust mods enable <uid>` hint
`install` prints) refer to your configured mods folder; for a copy elsewhere use
`farust mods enable ./test-install/<uid>` (a path also works) or `--mod`.

`--name` is your publisher name (1–24 letters, digits, `_ - .`), registered to your machine key on first use. The first publisher of a uid owns
it: only the same name **and** the same machine key may publish new versions (the key is
created on first use in your farust data folder as `matchmaking/player.key`; the environment
variable `FARUST_MM_KEY` overrides it with a 64-bit number, hex with `0x` or decimal, e.g.
`FARUST_MM_KEY=0x5eed1234` — keep the same key if you move machines). Versions are immutable: to change a published mod, raise `version`.

### Publish for real

Drop `--rendezvous` to use your configured server (`rendezvous_server=` in `settings.ini`,
or `FARUST_RENDEZVOUS=host:port`):

```sh
farust mod publish my_mod --name YOUR_NAME
```

Players then run `farust mod install my-mod-uid --enable` (or `my-mod-uid@^1.0` for a version
range) or use the in-game mod browser.

## B: a content package

A content package is the mod folder plus three files that make it verifiable and properly
licensed:

```text
package.toml          [package] name, uid, version (= mod_info.lua's), licence, attribution, description
                      [files] SHA-256 of every shipped file — written by `farust asset pack`
LICENSE-<licence>.txt full licence text (CC0-1.0 or CC-BY-SA-4.0)
CREDITS.toml          [[asset]] paths / title / authors / licence / original / ai_assisted
src/                  optional: your source files (not shipped)
```

Minimal `package.toml` (the `[files]` part is added by `asset pack`):

```toml
[package]
name = "Frontier Ops"
uid = "frontier-ops"
version = "1.0.0"
licence = "CC-BY-SA-4.0"
attribution = "Your Name"
description = "A map and a defence mission."
```

Minimal `CREDITS.toml`: every shipped file except `mod_info.lua`, `CREDITS.toml`, the licence
and top-level `*.md` must match a `paths` glob:

```toml
[[asset]]
paths = ["maps/**", "missions/**", "modes/**"]
title = "Frontier Ops maps, missions and modes"
authors = ["Your Name"]
licence = "CC-BY-SA-4.0"
original = true
ai_assisted = false
```

All keys: [manifest reference](reference/mod-manifest.md). Then:

```sh
farust asset pack my_mod                        # writes [files]; re-run after every change
farust asset check my_mod                       # hashes, licence, credits
farust asset bundle my_mod --out my_mod.farc    # prints the bundle's sha256
```

Share `my_mod.farc` and its sha256. Players install it verified:

```sh
farust asset install my_mod.farc --sha256 <hash> --enable
```

Only material you made or that is CC0 / CC-BY / CC-BY-SA / OFL may be shipped; nothing taken
from Forged Alliance or other games.
