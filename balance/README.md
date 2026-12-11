# Balance patches (Phase 118)

- `patches/` — balance patches, one directory per version (`<id>-v<version>`). A patch that
  has been played is never edited: a change is a new version, so replays still find the
  data they were recorded with. None is adopted yet.
- `samples/` — worked examples that exercise the pipeline. They are **not** part of the
  shipped balance.
- `seasons/` — A / B ladder season definitions (arms, shares, patch lists).

How to make, test and adopt a patch: [docs/BALANCE-PATCHES.md](../docs/BALANCE-PATCHES.md).

```sh
farust balance-patch run balance/samples/sample-striker-v1.0.0 --synthetic   # no FA data
farust balance-patch run balance/samples/sample-striker-v1.0.0               # FA install
```
