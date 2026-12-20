# 3D models from JLCPCB's library

How the STEP models in `../../models/` were made. Run from an empty scratch folder with this folder on the path
(the scripts cache downloads in the working folder):

1. `fetch.py` downloads, for each footprint definition in `PARTS`, the EasyEDA footprint and the STEP model that
   JLCPCB uses for that LCSC part.
2. `align.py` fits our pads (`our_fps.json`, read from Waffle) onto the EasyEDA footprint's, by pad number, or by pin
   name for the LEDs and transistors, and gives the turn and offset between the two footprints.
3. `make_models.py <out folder>` places each model the way EasyEDA does (its `c_rotation`, its outline on the
   footprint and its `z`), turns and moves it into our footprint's frame (x, -y, with z = 0 at the board's top), and
   writes one ASCII STEP per footprint.
4. Each file is attached in Waffle with `butter.drop.attach-model` (MCP), one board part per definition, from
   `probe-hs-outputs/models3d/`. Waffle stores the model as `models/<sha256>.step.gz`.

The crystal's pads in `our_fps.json` predate its renumbering; `make_models.py` overrides them.

The 10-pin header J2 (C56143520) has no model in JLCPCB's library. `box_header.py <out.step>` writes one from
the maker's drawing, already in Waffle's frame for J2's footprint, and it is attached the same way (step 4).
