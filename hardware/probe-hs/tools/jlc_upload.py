"""Make JLCPCB upload copies of the BOM and placement file that Waffle's "JLCPCB order" job writes.

    python tools/jlc_upload.py probe-hs-outputs/jobs/probe-hs-A-JLCPCB-<date>

writes BOM-probe-hs-JLC-upload.csv and CPL-probe-hs-JLC-upload.csv next to Waffle's files. Upload those two
and probe-hs-Gerber.zip. The changes:

- designator ranges written out in full (JLCPCB reads "C8-C22" as one designator) and units in ASCII;
- the hand-soldered 20-pin header J3 and the five bare test pads TP1-TP5 left out;
- rotations turned to JLCPCB's own footprints. Each was found by fitting our footprint's pads onto the
  EasyEDA footprint JLCPCB uses for that LCSC part (pad numbers, or pin names for the LEDs and transistors).
  Waffle's footprints for these packages start at a different angle from JLCPCB's;
- J1 (USB-C) moved to JLCPCB's footprint origin, 1.571 mm from ours toward the signal pins. Waffle's placement
  point is already 1.46 mm along that way, so it moves 0.111 mm more.
"""
import csv, math, os, re, sys

JOB = sys.argv[1]
DROP = {"J3", "TP1", "TP2", "TP3", "TP4", "TP5"}
# degrees to add to Waffle's CPL rotation, by footprint name
ROT = {"SOT-23-3": 180,                     # Q1-Q4 (C15127, C8545)
       "SOT95P237X112-3N": 180,             # Q5 (C8542)
       "SOT-223-3_TabPin2": 180,            # U1 (C6186)
       "SOT-23-6": 270,                     # U2 (C7519)
       "QFN-28_4x4mm_P0.4mm_EP2.7mm": 270,  # U3 (C19100608)
       "SOT-363_SC-70-6": 270}              # U4-U9 (C478004)
SHIFT = {"J1": 1.571 - 1.46}  # mm toward the part's pin side


def expand(s):
    out = []
    for tok in s.split(","):
        m = re.fullmatch(r"([A-Z]+)(\d+)-([A-Z]+)(\d+)", tok.strip())
        out += [f"{m.group(1)}{k}" for k in range(int(m.group(2)), int(m.group(4)) + 1)] if m else [tok.strip()]
    return out


def ascii_val(v):
    v = v.replace("µ", "u").replace("μ", "u").replace(" kΩ", "kOhm").replace(" MΩ", "MOhm").replace(" Ω", "Ohm")
    return re.sub(r"(\d) (?=[pnumkM]?F\b)", r"\1", v.replace("Ω", "Ohm"))


rows = list(csv.DictReader(open(os.path.join(JOB, "BOM-probe-hs.csv"), encoding="utf-8")))
footprint = {}
with open(os.path.join(JOB, "BOM-probe-hs-JLC-upload.csv"), "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["Comment", "Designator", "Footprint", "LCSC Part #"])
    parts = lines = 0
    for r in rows:
        refs = expand(r["Designator"])
        footprint.update({d: r["Footprint"] for d in refs})
        refs = [d for d in refs if d not in DROP]
        if refs:
            w.writerow([ascii_val(r["Comment"]), ",".join(refs), r["Footprint"], r["LCSC Part #"]])
            parts += len(refs)
            lines += 1
print(f"BOM: {lines} lines, {parts} parts")

cpl = list(csv.DictReader(open(os.path.join(JOB, "CPL-probe-hs.csv"), encoding="utf-8")))
with open(os.path.join(JOB, "CPL-probe-hs-JLC-upload.csv"), "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["Designator", "Mid X", "Mid Y", "Layer", "Rotation"])
    n = 0
    for r in cpl:
        d = r["Designator"]
        if d in DROP:
            continue
        x, y, rot = float(r["Mid X"].rstrip("m")), float(r["Mid Y"].rstrip("m")), float(r["Rotation"])
        if d in SHIFT:  # the pin side is (-sin, cos) of the rotation, in the CPL's y-up frame
            a = math.radians(rot)
            x, y = x - math.sin(a) * SHIFT[d], y + math.cos(a) * SHIFT[d]
        new = (rot + ROT.get(footprint.get(d, ""), 0)) % 360
        w.writerow([d, f"{x:.4f}mm", f"{y:.4f}mm", r["Layer"], f"{new:g}"])
        n += 1
        if new != rot or d in SHIFT:
            print(f"  {d}: rotation {rot:g} -> {new:g}, at ({x:.3f}, {y:.3f})")
print(f"CPL: {n} placements")
