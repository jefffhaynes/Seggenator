"""Line EasyEDA/JLC footprints and STEP models up with our Waffle footprints."""
import json, math, os, re
import numpy as np
import fetch, stepgeo
OURS = json.load(open("our_fps.json"))
def easy_pads(comp):
    ds = comp["result"]["packageDetail"]["dataStr"]; h = ds["head"]
    out = {}
    for s in ds["shape"]:
        if s.startswith("PAD~"):
            f = s.split("~")
            out[f[8]] = ((float(f[2]) - float(h["x"])) * 0.254, (float(f[3]) - float(h["y"])) * 0.254)
    return out
def easy_names(comp):
    names = {}
    for s in comp["result"]["dataStr"]["shape"]:
        if s.startswith("P~"):
            seg = s.split("^^"); num = seg[0].split("~")[3]
            try: name = seg[3].split("~")[4]
            except IndexError: name = ""
            names[num] = name
    return names
def rs(a, p):  # screen rotation (y down), a in degrees
    c, s = round(math.cos(math.radians(a))), round(math.sin(math.radians(a)))
    return np.array([p[0] * c - p[1] * s, p[0] * s + p[1] * c])
def fit(pairs):
    best = None
    for a in (0, 90, 180, 270):
        E = np.array([rs(a, e) for e, o in pairs]); O = np.array([o for e, o in pairs])
        t = (O - E).mean(0); err = math.sqrt(((O - E - t) ** 2).sum(1).mean())
        if best is None or err < best[2] - 1e-9: best = (a, t, err)
    return best
MEANINGFUL = re.compile(r"[A-Za-z]")
def analyse(d):
    lcsc = fetch.PARTS[d]; c = json.load(open(f"{lcsc}.json"))
    ours = {p["number"]: (p["x"], p["y"]) for p in OURS[d]["pads"]}
    ep = easy_pads(c); en = easy_names(c); on = OURS[d].get("pin_names") or {}
    common = [n for n in ours if n in ep]
    num = fit([(ep[n], ours[n]) for n in common]) if len(common) >= 2 else None
    # by pin function, for parts whose symbols name every pin uniquely (LEDs, transistors)
    name_fit = None
    if 2 <= len(ours) <= 3 and not OURS[d].get("pinMap"):
        o_by = {v: k for k, v in on.items() if MEANINGFUL.search(v or "")}
        e_by = {v: k for k, v in en.items() if MEANINGFUL.search(v or "")}
        shared = [nm for nm in o_by if nm in e_by and o_by[nm] in ours and e_by[nm] in ep]
        if len(shared) >= 2:
            name_fit = fit([(ep[e_by[nm]], ours[o_by[nm]]) for nm in shared])
    return {"lcsc": lcsc, "ours_n": len(ours), "easy_n": len(ep), "common": len(common), "num": num, "name": name_fit,
            "easy_names": en, "our_names": on}
if __name__ == "__main__":
    res = {}
    for d in fetch.PARTS:
        if not os.path.exists(f"{fetch.PARTS[d]}.json"): continue
        r = analyse(d); res[d] = r
        f = lambda x: None if x is None else (x[0], np.round(x[1], 3).tolist(), round(x[2], 3))
        print(f"{OURS[d]['fp'][:34]:34s} {r['lcsc']:10s} pads {r['ours_n']}/{r['easy_n']} common {r['common']}  by-number {f(r['num'])}  by-name {f(r['name'])}")
