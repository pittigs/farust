# Phase 180 — Building economy readout

Snapshots are `farust play SCMP_009 --snapshot-human --snapshot-ticks 900`
(`FARUST_FIXED_TIME=10`, `FARUST_SNAPSHOT_SELECT=econ,factory`, so a Land
Factory is selected and building while the economy overlay is on) at
1280×720 and 1920×1080 in English (`us`) and German (`de`).

## What changed

- The unit view now shows mass and energy as separate `+produced` /
  `-consumed` lines per second (live from `ui_parity::unit_econ`), instead of
  one net number that vanished at zero. Upkeep (shields, radar, stealth,
  fabricators, production toggles), build / upgrade / enhancement drain and
  the adjacency base plus bonus (`-12.0 E (-15.0 base, ADJ -20%)`) are split
  out on the line.
- While the army stalls, the line shows requested versus actual
  (`-6.0 of -12.0 E`, Phase 152 efficiency) in the Phase 172 stall colour.
- Multi-selection: the selection grid header shows the summed production and
  consumption of the selection, and each grid group's hover tooltip shows
  that group's totals.
- Hovering any own or allied structure (no selection needed) shows the same
  economy lines as a tooltip; enemy structures show nothing.
- The economy overlay (Ctrl+Shift+E) draws the same per-resource
  produced / consumed numbers above buildings in the TrueType font.
- Content factions get their own lines: Bloom biomass regeneration and
  severing, Lattice well conversion and control-field state, and the
  Rustborn salvage hold and scrapyard rebuilds.

## Split out

- Rustborn salvage *delivery* rate: holds empty into the army storage in one
  sim step, so there is no per-unit delivery rate in sim state to read. The
  readout shows the hold itself (`Salvage hold X / Y`); a per-second
  delivery number would need a sim change and stays out of this UI phase.

UI only: rules v31, protocol v31 and `sim-run --ticks 10000 --hash`
(`35db8f2bd7a6faf2`) are unchanged, and the unit-view panel keeps its
332×116 Phase 142 size.
