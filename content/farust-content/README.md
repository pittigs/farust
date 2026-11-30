# farust-content

Original art for the farust factions (Phase 123 content package). Licence: **CC-BY-SA-4.0**
(`LICENSE-CC-BY-SA-4.0.txt`); per-file credits in `CREDITS.toml`. The engine code that reads
it is GPL; this folder is a separate package with its own licence and is installed like a mod:

```sh
farust asset import src/bloom/bloom_gnat --package . --id bloom_gnat --class t1 --name Gnat
farust asset pack .                  # rewrite package.toml [files] (SHA-256 of every shipped file)
farust asset check .                 # licence, hashes, credits coverage
farust asset bundle . --out farust-content.farc
farust asset install farust-content.farc --sha256 <hash printed by bundle>
farust asset view . bloom_gnat --distance 3 --snapshot gnat.png
```

`src/` holds the sources (authoring scripts, glTF, PNG, WAV/OGG) and is not part of the shipped
package. Conventions: `docs/art/PIPELINE.md`, `docs/ART_STYLE.md`.
