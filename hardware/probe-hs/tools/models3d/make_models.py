"""Turn each EasyEDA/LCSC STEP model into our Waffle footprint's model frame.
Model frame (Waffle): footprint (x, y) with y down -> model (x, -y); z = 0 at the part's seating face."""
import json, math, os, re, sys
import numpy as np
import fetch, stepgeo, align
OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
# the crystal footprint was renumbered after our_fps.json was written
XT = "01a28ca1-5183-7a72-b86b-452a9bf7dc83"
align.OURS[XT]["pads"] = [{"number": n, "x": x, "y": y} for n, x, y in
                          (("1", -1.125, 0.8), ("2", 1.125, 0.8), ("3", 1.125, -0.8), ("4", -1.125, -0.8))]
done, report = {}, []
for d, lcsc in fetch.PARTS.items():
    if not os.path.exists(f"{lcsc}.json"):
        report.append((d, lcsc, "no EasyEDA data")); continue
    c = json.load(open(f"{lcsc}.json"))
    r = align.analyse(d)
    f = r["name"] or r["num"]
    theta, t, err = f[0], np.asarray(f[1]), f[2]
    # offset from the pad sets' bounding-box centres, not their means (pads of different sizes bias the mean)
    E = np.array([align.rs(theta, v) for v in align.easy_pads(c).values()])
    O = np.array([(p["x"], p["y"]) for p in align.OURS[d]["pads"]])
    if err > 0.01: t = (O.min(0) + O.max(0)) / 2 - (E.min(0) + E.max(0)) / 2
    h = c["result"]["packageDetail"]["dataStr"]["head"]; hx, hy = float(h["x"]), float(h["y"])
    node = fetch.model_nodes(c)[0]; a = node["attrs"]
    raw = open(f"raw/{a['uuid']}.step", "rb").read()
    try: text = raw.decode("utf-8")
    except UnicodeDecodeError: text = raw.decode("gbk", errors="replace")  # EasyEDA's solid names are GBK Chinese
    # ISO 10303-21 keeps files ASCII: other characters go in \X2\...\X0\ (UTF-16 hex)
    text = re.sub(r"[^\x00-\x7f]+", lambda m: "\\X2\\" + m.group(0).encode("utf-16-be").hex().upper() + "\\X0\\", text)
    u = stepgeo.units_mm(text)
    rot = [float(v) for v in a["c_rotation"].split(",")]
    R0 = stepgeo.rz(rot[2]) @ stepgeo.ry(rot[1]) @ stepgeo.rx(rot[0])
    V = (R0 @ (stepgeo.vertices(text) * u).T).T
    lo, hi = V.min(0), V.max(0); mc = (lo + hi) / 2
    pts = []
    for ch in node.get("childNodes", []):
        p = ch["attrs"].get("points")
        if p:
            v = [float(x) for x in p.replace(",", " ").split()]; pts += list(zip(v[0::2], v[1::2]))
    P = (np.array(pts) - [hx, hy]) * 0.254
    oc = (P.min(0) + P.max(0)) / 2; osz = P.max(0) - P.min(0)
    if np.any(osz < 0.6 * (hi - lo)[:2]):  # outline unusable: centre the model on JLC's pads
        ep = np.array(list(align.easy_pads(c).values())); oc = (ep.min(0) + ep.max(0)) / 2; src = "pads"
    else: src = "outline"
    # canvas (y down) position of the model centre -> translation in canvas
    T_easy = oc - np.array([mc[0], -mc[1]])
    zshift = float(a["z"]) * 0.254 - lo[2]
    Rt = stepgeo.rz(-theta) @ R0
    txy = stepgeo.rz(-theta)[:2, :2] @ np.array([T_easy[0], -T_easy[1]]) + np.array([t[0], -t[1]])
    T = np.array([txy[0], txy[1], zshift])
    out = stepgeo.transform(text, Rt, T / u)  # points are in file units; R acts on them, T in file units
    W = stepgeo.vertices(out) * u
    name = align.OURS[d]["fp"]
    path = os.path.join(OUT, f"{name}_{lcsc}.step" if name == "SOT-23-3" else name + ".step")
    done[name] = out
    open(path, "w", encoding="ascii", newline="").write(out)
    # compare with our pads (model frame)
    ours = np.array([[p["x"], -p["y"]] for p in align.OURS[d]["pads"]])
    report.append((d, lcsc, f"theta {theta} t {np.round(t,3).tolist()} err {err:.3f} rot {a['c_rotation']} z {zshift:+.3f} ({src}) -> "
                   f"x {W[:,0].min():.2f}..{W[:,0].max():.2f} y {W[:,1].min():.2f}..{W[:,1].max():.2f} z {W[:,2].min():.2f}..{W[:,2].max():.2f} | "
                   f"pads x {ours[:,0].min():.2f}..{ours[:,0].max():.2f} y {ours[:,1].min():.2f}..{ours[:,1].max():.2f} -> {os.path.basename(path)}"))
    if d == "01a28ca1-f036-7e64-b5dd-9e8b8ec2d3e7":  # THT header: pin tips vs our pads
        tips = W[W[:, 2] < W[:, 2].min() + 0.05][:, :2]
        dist = [np.min(np.hypot(*(tips - q).T)) for q in ours]
        print("J3 pin tips: nearest tip to each pad, max", round(max(dist), 3), "tips", len(tips))
for d, l, s in report: print(f"{align.OURS.get(d, {}).get('fp', d)[:30]:30s} {l:10s} {s}")
