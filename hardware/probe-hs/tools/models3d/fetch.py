"""Fetch EasyEDA/LCSC footprint data and STEP models for the probe-hs parts (cached)."""
import json, os, urllib.request, time
UA = {"User-Agent": "Mozilla/5.0 (parts-model-fetch)"}
PARTS = {
    "gen-cap-0603-11537b57": "C19702", "gen-cap-0805-8368dd1f": "C45783", "gen-cap-0402-688d649e": "C1525",
    "gen-led-0603-1a081b88": "C2286", "01a28ca1-ed82-70a0-84d5-b7b880ac7328": "C165948",
    "01a28ca1-ef18-714b-823c-9f952f4d214b": "C56143520", "01a28ca1-f036-7e64-b5dd-9e8b8ec2d3e7": "C2977593",
    "01a28ca1-ebe5-7018-bd3e-f3f885ec2381": "C15127", "01a28ca1-ecbd-7ae4-a244-aa9b4ecdb2dd": "C8545",
    "gen-res-0402-65428923": "C25741", "01a28ca1-ee58-71c1-a989-6badd5ffce3e": "C318884",
    "01a28ca1-e244-7604-afcd-0acc3146c622": "C6186", "01a28ca1-f144-72cc-81a5-831bb36a1128": "C7519",
    "01a28ca1-50dc-7e2b-9d35-4a93ae99ad3e": "C19100608", "01a28ca1-e301-7cc4-a868-e13c08aba3f4": "C478004",
    "01a28ca1-5183-7a72-b86b-452a9bf7dc83": "C9002", "starter-q-pnp": "C8542", "starter-led-0805": "C2297",
}
def get(url, path):
    if os.path.exists(path): return open(path, "rb").read()
    for i in range(4):
        try:
            data = urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=90).read()
            open(path, "wb").write(data); return data
        except Exception as e:
            print("retry", url, e); time.sleep(2 ** i)
    raise RuntimeError(url)
def component(lcsc):
    return json.loads(get(f"https://easyeda.com/api/products/{lcsc}/components?version=6.4.19.5", f"{lcsc}.json"))
def model_nodes(comp):
    ds = comp["result"]["packageDetail"]["dataStr"]
    out = []
    for s in ds["shape"]:
        if s.startswith("SVGNODE"):
            n = json.loads(s.split("~", 1)[1])
            if n["attrs"].get("c_etype") == "outline3D": out.append(n)
    return out
if __name__ == "__main__":
    os.makedirs("raw", exist_ok=True)
    for d, lcsc in PARTS.items():
        c = component(lcsc)
        if not c.get("success"):
            print(lcsc, "NOT FOUND", c.get("message")); os.remove(f"{lcsc}.json"); continue
        pk = c["result"]["packageDetail"]
        ns = model_nodes(c)
        for n in ns:
            a = n["attrs"]
            data = get(f"https://modules.easyeda.com/qAxj6KHrDKw4blvCG8QJPs7Y/{a['uuid']}", f"raw/{a['uuid']}.step")
            print(lcsc, pk["title"][:40], "|", a["title"][:45], "rot", a["c_rotation"], "z", a["z"], "step", len(data), data[:15])
        if not ns: print(lcsc, pk["title"], "NO 3D MODEL")
