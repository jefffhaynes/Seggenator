# 3D models

`models.py <out folder>` writes the STEP model of every probe-hs footprint, one file per footprint, and checks
each one first. Nothing comes from another model library: each model is drawn from the package's nominal sizes
(the `BUILDERS` table, with the drawing or outline each size comes from) on the footprint's own pads
(`footprints.json`), so the files are covered by `hardware/LICENSE` like the rest of the design.

- Models are in Waffle's frame for the footprint: x, -y, with z = 0 at the board's top, in mm.
- Every solid is a straight extrusion of a flat outline (most are boxes), written as a plain AP214 B-rep with one
  colour per solid.
- Before writing, the script checks that every solid is closed and faces out, that every SMD pad has a metal foot
  on it and no foot touches two pads, and that every through-hole pad has a pin inside its copper. It prints one
  line per part and exits with 1 if a check fails.

To change a model, edit its row in `BUILDERS` (or its builder), then:

1. If a footprint changed, read its pads again from the board with Waffle's `inspect_component` and update
   `footprints.json` (keyed by definition id; `ref` is one part that uses it).
2. Run `python models.py ../../probe-hs-outputs/models3d/own` from this folder.
3. Attach each changed file in Waffle with `butter.drop.attach-model` (MCP), on one board part per definition, from
   `probe-hs-outputs/models3d/own/`. Waffle stores the model as `models/<sha256>.step.gz`; remove the file it
   replaced from `models/`, since Waffle leaves it there.
