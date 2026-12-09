# Sporeling Bloomhost (`sporeling`)

A farust faction mod scaffolded by `farust faction new` (Phase 130). Guide:
`docs/modding/faction-kit.md` in the farust repository.

```sh
farust faction check .                                   # everything in one pass
farust --mod . skirmish SCMP_007 --factions sporeling,uef --ai hard,easy --quiet
farust asset pack . && farust asset check .              # refresh + verify hashes
farust asset bundle . --out sporeling.farc                   # ship it
```

Layout: `factions/sporeling/sporeling_faction.bp` (faction definition), `units/<id>/<id>_unit.bp`
(gameplay), `factions/sporeling/units|meshes|textures|icons|anims|audio/` (engine art written by
`farust asset import`), `src/` (art sources, not shipped), `loc/us/`, `missions/`.
Licence: CC-BY-SA-4.0 (`LICENSE-CC-BY-SA-4.0.txt`), credits in `CREDITS.toml`.
