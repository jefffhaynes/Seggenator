"""Minimal STEP helpers: bbox from CARTESIAN_POINTs, rigid transform of every point and direction."""
import re, math
import numpy as np
NUM = r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?"
PT = re.compile(r"(CARTESIAN_POINT\s*\(\s*'[^']*'\s*,\s*\(\s*)(" + NUM + r")\s*,\s*(" + NUM + r")\s*,\s*(" + NUM + r")(\s*\)\s*\))")
DIR = re.compile(r"(DIRECTION\s*\(\s*'[^']*'\s*,\s*\(\s*)(" + NUM + r")\s*,\s*(" + NUM + r")\s*,\s*(" + NUM + r")(\s*\)\s*\))")
def points(text):
    return np.array([[float(m.group(2)), float(m.group(3)), float(m.group(4))] for m in PT.finditer(text)])
def units_mm(text):
    # SI_UNIT(.MILLI.,.METRE.) -> mm; CONVERSION_BASED_UNIT('INCH') -> inch
    if re.search(r"SI_UNIT\s*\(\s*\.MILLI\.\s*,\s*\.METRE\.", text): return 1.0
    if re.search(r"'INCH'", text, re.I): return 25.4
    return None
def placements(text):
    return len(re.findall(r"ITEM_DEFINED_TRANSFORMATION", text)), len(re.findall(r"CONTEXT_DEPENDENT_SHAPE_REPRESENTATION", text))
def fmt(v):
    s = ("%.6f" % v).rstrip("0")
    if s.endswith("."): s += "0"
    if s in ("-0.0",): s = "0.0"
    return s
def transform(text, R, T):
    R = np.asarray(R, float); T = np.asarray(T, float)
    def fp(m):
        p = R @ np.array([float(m.group(2)), float(m.group(3)), float(m.group(4))]) + T
        return m.group(1) + ", ".join(fmt(x) for x in p) + m.group(5)
    def fd(m):
        d = R @ np.array([float(m.group(2)), float(m.group(3)), float(m.group(4))])
        return m.group(1) + ", ".join(fmt(x) for x in d) + m.group(5)
    return DIR.sub(fd, PT.sub(fp, text))
def rx(a):
    c, s = math.cos(math.radians(a)), math.sin(math.radians(a)); return np.array([[1, 0, 0], [0, c, -s], [0, s, c]])
def ry(a):
    c, s = math.cos(math.radians(a)), math.sin(math.radians(a)); return np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]])
def rz(a):
    c, s = math.cos(math.radians(a)), math.sin(math.radians(a)); return np.array([[c, -s, 0], [s, c, 0], [0, 0, 1]])
VP = re.compile(r"VERTEX_POINT\s*\(\s*'[^']*'\s*,\s*#(\d+)\s*\)")
ENT = re.compile(r"#(\d+)\s*=\s*CARTESIAN_POINT\s*\(\s*'[^']*'\s*,\s*\(\s*(" + NUM + r")\s*,\s*(" + NUM + r")\s*,\s*(" + NUM + r")")
def vertices(text):
    pts = {int(m.group(1)): (float(m.group(2)), float(m.group(3)), float(m.group(4))) for m in ENT.finditer(text)}
    ids = [int(m.group(1)) for m in VP.finditer(text)]
    return np.array([pts[i] for i in ids if i in pts])
