#!/usr/bin/env python3
"""Authoring script for `lattice_node_pylon` — Node Pylon (The Lattice T1 static node).

Phase 187 rebuild on the art standard (`lattice187.NodeTower`, shared with the Node Hub and
Node Nexus). Original design from docs/ART_STYLE.md §4.6: "static node frames, rings 1 / 2 / 3,
on wide tripod bases". The pylon carries one ring.

- A hexagonal basalt hub (`body`) and a slate mast with palladium collars.
- Three wide tripod legs (`outrigger_01..03`): a team-paned foot pad, a ground strut and an
  upright tine curving in past the ring to a glowing tip; they open on deploy.
- The octahedral node core (`core`) with team panes on its upper facets and a lens apex.
- One segmented field ring (`ring_01`).

Clips: idle, build, deploy (the legs open outward), death. CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

lc = L.lc
ID = "lattice_node_pylon"
SEED = 7470
NODE = L.NodeTower(k=1.0, rings=1)


def main():
    rig = NODE.rig()

    def extras(here):
        lc.write_icons(here, ID, "node", "node", 1, "Lattice T1 Node Pylon: hollow double diamond + linked rings + T1 pip")
        lc.write_wav(here, f"{ID}_ambient.wav", lc.synth_ambient_shimmer(base_hz=235.0, dur=2.0, pulse_hz=1.0))
        lc.write_ogg(here, f"{ID}_select.ogg", lc.synth_select_chime(base_hz=680.0, dur=0.38, interval_ratio=1.5))

    L.finish(HERE, ID, rig, NODE.mesh, NODE.clips(rig, deploy=True), SEED, levels=[1, 3], extras=extras)


if __name__ == "__main__":
    main()
