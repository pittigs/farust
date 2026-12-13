#!/usr/bin/env python3
"""Authoring script for `lattice_node_hub` — Node Hub (The Lattice T2 static node).

Phase 187 rebuild on the art standard (`lattice187.NodeTower`, shared with the Node Pylon and
the other static node); until Phase 187 the Node Hub came from the Phase 126 kit. Original design
from docs/ART_STYLE.md §4.6: "static node frames, rings 1 / 2 / 3, on wide tripod bases". The
T2 node is the pylon's frame scaled up with two nested, differently tilted rings
(`ring_01..02`) and taller tripod tines (`outrigger_01..03`).

Clips: idle (the rings counter-rotate), death. CC-BY-SA-4.0.
"""

import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(HERE))
import lattice187 as L  # noqa: E402

ID = "lattice_node_hub"
SEED = 7471
NODE = L.NodeTower(k=1.25, rings=2)


def main():
    rig = NODE.rig()
    L.finish(HERE, ID, rig, NODE.mesh, NODE.clips(rig, build=False), SEED, levels=[1, 3],
             grade={L.CER_A: (0.55, 1.7), L.CER_B: (0.4, 1.6), L.SLATE: (0.5, 1.6), L.PALL_B: (0.45, 1.6)},
             extras=lambda here: L.kit_extras(here, ID))


if __name__ == "__main__":
    main()
