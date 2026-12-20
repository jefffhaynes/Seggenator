"""Our own STEP models for every probe-hs footprint.

Each model is drawn here from the package's outline (the maker's drawing or the JEDEC/EIA outline it follows) and
placed on the footprint's own pads from `footprints.json` (read from Waffle), so pin 1 and every lead land where
the copper is. Nothing is taken from another model library, so the files are covered by this folder's licence.

Models are in Waffle's frame for the footprint: footprint x, minus footprint y, z up from the board's top, in mm.
Every solid is a prism (a flat outline, possibly with holes, swept straight along x, y or z), written as a plain
AP214 B-rep with one colour per solid.

    python models.py <out folder>        writes one <footprint>.step per footprint
"""
import json
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))

# colours
BLACK, DARK, WHITE = (0.10, 0.10, 0.10), (0.18, 0.18, 0.19), (0.93, 0.93, 0.90)
TIN, GOLD, STEEL = (0.80, 0.80, 0.82), (0.83, 0.66, 0.22), (0.72, 0.73, 0.76)
MLCC, CERAMIC, MARK = (0.70, 0.56, 0.40), (0.88, 0.84, 0.72), (0.75, 0.75, 0.75)
BLUE_LENS, GREEN_LENS = (0.45, 0.62, 1.00), (0.55, 0.92, 0.55)


# --------------------------------------------------------------------------------------------------------------
# geometry: prisms

def area(poly):
    return 0.5 * sum(poly[i][0] * poly[(i + 1) % len(poly)][1] - poly[(i + 1) % len(poly)][0] * poly[i][1]
                     for i in range(len(poly)))


AXES = {"z": (0, 1, 2), "x": (1, 2, 0), "y": (2, 0, 1)}   # (u, v, w) with u x v = w


class Model:
    def __init__(self):
        self.solids = []        # (faces, colour); a face is [outer loop, hole loops...], each loop a list of points

    def prism(self, axis, outline, a, b, colour, holes=()):
        """`outline` (and `holes`) in the (u, v) plane of `axis` (z: (x, y); x: (y, z); y: (z, x)), swept from w=a to w=b."""
        iu, iv, iw = AXES[axis]
        def p3(uv, w):
            p = [0.0, 0.0, 0.0]
            p[iu], p[iv], p[iw] = uv[0], uv[1], w
            return tuple(p)
        outer = list(outline) if area(outline) > 0 else list(outline)[::-1]
        hs = [list(h) if area(h) < 0 else list(h)[::-1] for h in holes]
        a, b = min(a, b), max(a, b)
        faces = [[[p3(q, b) for q in outer]] + [[p3(q, b) for q in h] for h in hs],
                 [[p3(q, a) for q in outer[::-1]]] + [[p3(q, a) for q in h[::-1]] for h in hs]]
        for loop in [outer] + hs:
            for i in range(len(loop)):
                p, q = loop[i], loop[(i + 1) % len(loop)]
                faces.append([[p3(p, a), p3(q, a), p3(q, b), p3(p, b)]])
        self.solids.append((faces, colour))

    def box(self, x0, x1, y0, y1, z0, z1, colour):
        self.prism("z", [(x0, y0), (x1, y0), (x1, y1), (x0, y1)], z0, z1, colour)

    def cylinder(self, cx, cy, r, z0, z1, colour, n=24):
        self.prism("z", [(cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n)) for i in range(n)],
                   z0, z1, colour)


def stadium(cx, cz, w, h, n=10):
    """A rounded slot in the (x, z) plane: w wide, h tall, ends of radius h/2."""
    r, pts = h / 2, []
    for i in range(n + 1):                                    # right end, bottom to top
        t = -math.pi / 2 + math.pi * i / n
        pts.append((cx + w / 2 - r + r * math.cos(t), cz + r * math.sin(t)))
    for i in range(n + 1):                                    # left end, top to bottom
        t = math.pi / 2 + math.pi * i / n
        pts.append((cx - w / 2 + r + r * math.cos(t), cz + r * math.sin(t)))
    return pts


# --------------------------------------------------------------------------------------------------------------
# STEP writer

def fmt(v):
    v = 0.0 if abs(v) < 5e-7 else v
    s = f"{v:.6f}".rstrip("0")
    return s + "0" if s.endswith(".") else s


def write_step(model, path, name, description):
    lines, n = [], [0]
    def add(text):
        n[0] += 1
        lines.append(f"#{n[0]}={text};")
        return n[0]
    def point(p):
        return add(f"CARTESIAN_POINT('',({fmt(p[0])},{fmt(p[1])},{fmt(p[2])}))")
    def direction(d):
        return add(f"DIRECTION('',({fmt(d[0])},{fmt(d[1])},{fmt(d[2])}))")

    app = add("APPLICATION_CONTEXT('automotive design')")
    add(f"APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000,#{app})")
    pctx = add(f"PRODUCT_CONTEXT('',#{app},'mechanical')")
    prod = add(f"PRODUCT('{name}','{name}','{description}',(#{pctx}))")
    add(f"PRODUCT_RELATED_PRODUCT_CATEGORY('part',$,(#{prod}))")
    pdf = add(f"PRODUCT_DEFINITION_FORMATION('','',#{prod})")
    pdc = add(f"PRODUCT_DEFINITION_CONTEXT('part definition',#{app},'design')")
    pd = add(f"PRODUCT_DEFINITION('design','',#{pdf},#{pdc})")
    pds = add(f"PRODUCT_DEFINITION_SHAPE('','',#{pd})")
    lu = add("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))")
    au = add("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.))")
    su = add("(NAMED_UNIT(*)SI_UNIT($,.STERADIAN.)SOLID_ANGLE_UNIT())")
    unc = add(f"UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06),#{lu},'distance_accuracy_value','confusion accuracy')")
    ctx = add(f"(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#{unc}))"
              f"GLOBAL_UNIT_ASSIGNED_CONTEXT((#{lu},#{au},#{su}))REPRESENTATION_CONTEXT('3D','3D'))")
    origin = add(f"AXIS2_PLACEMENT_3D('',#{point((0, 0, 0))},#{direction((0, 0, 1))},#{direction((1, 0, 0))})")

    styles = {}
    def style(rgb):
        if rgb not in styles:
            c = add(f"COLOUR_RGB('',{fmt(rgb[0])},{fmt(rgb[1])},{fmt(rgb[2])})")
            f = add(f"FILL_AREA_STYLE('',(#{add(f'FILL_AREA_STYLE_COLOUR({chr(39)}{chr(39)},#{c})')}))")
            s = add(f"SURFACE_SIDE_STYLE('',(#{add(f'SURFACE_STYLE_FILL_AREA(#{f})')}))")
            styles[rgb] = add(f"PRESENTATION_STYLE_ASSIGNMENT((#{add(f'SURFACE_STYLE_USAGE(.BOTH.,#{s})')}))")
        return styles[rgb]

    solid_ids, styled = [], []
    for faces, rgb in model.solids:
        vid, edges = {}, {}
        def vertex(p):
            k = tuple(round(c, 6) for c in p)
            if k not in vid:
                vid[k] = (add(f"VERTEX_POINT('',#{point(k)})"), k)
            return vid[k]
        def oriented(p, q):
            (a, pa), (b, pb) = vertex(p), vertex(q)
            key = frozenset((a, b))
            if key not in edges:
                d = [pb[i] - pa[i] for i in range(3)]
                ln = math.sqrt(sum(c * c for c in d))
                line = add(f"LINE('',#{point(pa)},#{add(f'VECTOR({chr(39)}{chr(39)},#{direction([c / ln for c in d])},{fmt(ln)})')})")
                edges[key] = (add(f"EDGE_CURVE('',#{a},#{b},#{line},.T.)"), a)
            e, start = edges[key]
            return add(f"ORIENTED_EDGE('',*,*,#{e},{'.T.' if start == a else '.F.'})")
        face_ids = []
        for loops in faces:
            outer = loops[0]
            nx = ny = nz = 0.0                                     # Newell's normal of the outer loop
            for i in range(len(outer)):
                p, q = outer[i], outer[(i + 1) % len(outer)]
                nx += (p[1] - q[1]) * (p[2] + q[2]); ny += (p[2] - q[2]) * (p[0] + q[0]); nz += (p[0] - q[0]) * (p[1] + q[1])
            ln = math.sqrt(nx * nx + ny * ny + nz * nz)
            normal = (nx / ln, ny / ln, nz / ln)
            d = [outer[1][i] - outer[0][i] for i in range(3)]
            dl = math.sqrt(sum(c * c for c in d))
            bounds = []
            for k, loop in enumerate(loops):
                el = add(f"EDGE_LOOP('',({','.join('#%d' % oriented(loop[i], loop[(i + 1) % len(loop)]) for i in range(len(loop)))}))")
                bounds.append(add(f"{'FACE_OUTER_BOUND' if k == 0 else 'FACE_BOUND'}('',#{el},.T.)"))
            place = add(f"AXIS2_PLACEMENT_3D('',#{point(outer[0])},#{direction(normal)},#{direction([c / dl for c in d])})")
            face_ids.append(add(f"ADVANCED_FACE('',({','.join('#%d' % b for b in bounds)}),#{add(f'PLANE({chr(39)}{chr(39)},#{place})')},.T.)"))
        solid = add(f"MANIFOLD_SOLID_BREP('',#{add(f'CLOSED_SHELL({chr(39)}{chr(39)},({chr(44).join(chr(35) + str(f) for f in face_ids)}))')})")
        solid_ids.append(solid)
        styled.append(add(f"STYLED_ITEM('color',(#{style(rgb)}),#{solid})"))
    rep = add(f"ADVANCED_BREP_SHAPE_REPRESENTATION('',(#{origin},{','.join('#%d' % s for s in solid_ids)}),#{ctx})")
    add(f"SHAPE_DEFINITION_REPRESENTATION(#{pds},#{rep})")
    add(f"MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',({','.join('#%d' % s for s in styled)}),#{ctx})")
    head = ["ISO-10303-21;", "HEADER;", f"FILE_DESCRIPTION(('{description}'),'2;1');",
            f"FILE_NAME('{name}.step','2026-12-20T00:00:00',(''),(''),'probe-hs tools/models3d/models.py','','');",
            "FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));", "ENDSEC;", "DATA;"]
    with open(path, "w", encoding="ascii", newline="\n") as f:
        f.write("\n".join(head + lines + ["ENDSEC;", "END-ISO-10303-21;", ""]))


# --------------------------------------------------------------------------------------------------------------
# packages. `pads` are in Waffle's model frame: (number, x, y, w, h) with y = -footprint y.

def model_pads(fp):
    return [(p["n"], p["x"], -p["y"], p["w"], p["h"], p["drill"]) for p in fp["pads"]]


def centre(pads):
    xs, ys = [p[1] for p in pads], [p[2] for p in pads]
    return (min(xs) + max(xs)) / 2, (min(ys) + max(ys)) / 2


def chip(m, pads, L, W, H, term, body, top=None, top_t=0.0):
    """Two-terminal chip along x: end terminations `term` long, the body between (and an optional top layer)."""
    cx, cy = centre(pads)
    m.box(cx - L / 2 + term, cx + L / 2 - term, cy - W / 2, cy + W / 2, 0, H - top_t, body)
    if top:
        m.box(cx - L / 2 + term, cx + L / 2 - term, cy - W / 2, cy + W / 2, H - top_t, H, top)
    for s in (-1, 1):
        x0, x1 = sorted((cx + s * L / 2, cx + s * (L / 2 - term)))
        m.box(x0, x1, cy - W / 2 - 0.01, cy + W / 2 + 0.01, 0, H + 0.01, TIN)


def chip_led(m, pads, L, W, H, base_h, lens):
    """Chip LED along x: a white base with tinned ends, and a clear lens tinted with its colour on top."""
    cx, cy = centre(pads)
    term = 0.3 if L < 1.8 else 0.4
    m.box(cx - L / 2 + term, cx + L / 2 - term, cy - W / 2, cy + W / 2, 0, base_h, WHITE)
    for s in (-1, 1):
        x0, x1 = sorted((cx + s * L / 2, cx + s * (L / 2 - term)))
        m.box(x0, x1, cy - W / 2, cy + W / 2, 0, base_h, TIN)
    m.box(cx - L / 2 + 0.1, cx + L / 2 - 0.1, cy - W / 2, cy + W / 2, base_h, H, lens)


def gullwing(m, pads, body_x, body_y, z0, z1, lead_w, lead_t, span, foot, exit_z, wide=None, colour=BLACK, dot=None):
    """A moulded body with gull-wing leads out of its +x and -x sides: `span` tip to tip, feet `foot` long, each
    lead on its pad's y. `wide` maps a pad number to a wider lead (SOT-223's tab); `dot` (a radius) marks pin 1."""
    cx, cy = centre(pads)
    m.box(cx - body_x / 2, cx + body_x / 2, cy - body_y / 2, cy + body_y / 2, z0, z1, colour)
    edge = body_x / 2
    tip = span / 2
    heel = tip - foot
    for (num, px, py, pw, ph, _) in pads:
        s = 1 if px > cx else -1
        r0 = edge - 0.15
        r1 = max(min(edge + 0.1, heel - 0.08), edge - 0.05)
        d = 0.6 * lead_t
        prof = [(r0, exit_z - lead_t), (r1 - d, exit_z - lead_t), (heel - d, 0.0), (tip, 0.0),
                (tip, lead_t), (heel, lead_t), (r1, exit_z), (r0, exit_z)]
        w = (wide or {}).get(num, lead_w)
        m.prism("y", [(z, cx + s * r) for (r, z) in prof], py - w / 2, py + w / 2, TIN)
    if dot:
        p1 = [p for p in pads if p[0] == "1"][0]
        dx = cx + (body_x / 2 - 2.2 * dot) * (1 if p1[1] > cx else -1)
        dy = p1[2] if abs(p1[2] - cy) < body_y / 2 - 2 * dot else cy + (body_y / 2 - 2.2 * dot) * (1 if p1[2] > cy else -1)
        m.cylinder(dx, dy, dot, z1, z1 + 0.01, MARK)


def qfn(m, pads, size, H, term_l, term_w, term_t=0.2):
    cx, cy = centre([p for p in pads if p[3] < 1.5])
    h = size / 2
    m.box(cx - h, cx + h, cy - h, cy + h, 0.0, H, BLACK)
    for (num, px, py, pw, ph, _) in pads:
        if pw > 1.5:                                              # exposed pad
            m.box(px - pw / 2 + 0.05, px + pw / 2 - 0.05, py - ph / 2 + 0.05, py + ph / 2 - 0.05, -0.0, 0.02, TIN)
            continue
        if pw > ph:                                               # pad along x: on the left or right side
            s = 1 if px > cx else -1
            x0, x1 = sorted((cx + s * (h + 0.01), cx + s * (h - term_l)))
            m.box(x0, x1, py - term_w / 2, py + term_w / 2, 0.0, term_t, TIN)
        else:
            s = 1 if py > cy else -1
            y0, y1 = sorted((cy + s * (h + 0.01), cy + s * (h - term_l)))
            m.box(px - term_w / 2, px + term_w / 2, y0, y1, 0.0, term_t, TIN)
    p1 = [p for p in pads if p[0] == "1"][0]
    sx = 1 if p1[1] > cx else -1
    sy = 1 if p1[2] > cy else -1
    m.cylinder(cx + sx * (h - 0.5), cy + sy * (h - 0.5), 0.2, H, H + 0.01, MARK)


def crystal(m, pads, L, W, H):
    cx, cy = centre(pads)
    m.box(cx - L / 2, cx + L / 2, cy - W / 2, cy + W / 2, 0.06, 0.3, CERAMIC)
    m.box(cx - L / 2 + 0.15, cx + L / 2 - 0.15, cy - W / 2 + 0.15, cy + W / 2 - 0.15, 0.3, H, STEEL)
    for (num, px, py, pw, ph, _) in pads:                         # terminals under each corner, out to the edges
        sx, sy = (1 if px > cx else -1), (1 if py > cy else -1)
        x0, x1 = sorted((cx + sx * L / 2, cx + sx * (L / 2 - 1.0)))
        y0, y1 = sorted((cy + sy * W / 2, cy + sy * (W / 2 - 0.8)))
        m.box(x0, x1, y0, y1, 0.0, 0.06, GOLD)
    p1 = [p for p in pads if p[0] == "1"][0]
    m.cylinder(cx + (L / 2 - 0.45) * (1 if p1[1] > cx else -1), cy + (W / 2 - 0.45) * (1 if p1[2] > cy else -1),
               0.12, H, H + 0.01, MARK)


def tact_switch(m, pads):
    """XKB TS-1187A-B-A-B: 5.1 mm square, the base to 0.9 mm, the cover to 1.2, a 2 mm plunger to 1.5 (code A),
    four 0.5 mm legs 0.3 thick, 6.5 mm tip to tip."""
    cx, cy = centre(pads)
    m.box(cx - 2.55, cx + 2.55, cy - 2.55, cy + 2.55, 0.0, 0.9, BLACK)
    m.box(cx - 2.55, cx + 2.55, cy - 2.55, cy + 2.55, 0.9, 1.2, STEEL)
    m.cylinder(cx, cy, 1.0, 1.2, 1.5, DARK)
    for (num, px, py, pw, ph, _) in pads:
        x0, x1 = sorted((cx + (1 if px > cx else -1) * 2.3, cx + (1 if px > cx else -1) * 3.25))
        m.box(x0, x1, py - 0.25, py + 0.25, 0.0, 0.3, TIN)


def usb_c(m, pads):
    """HRO TYPE-C-31-M-12: a 8.94 x 3.26 mm shell, 7.3 mm long, mouth at the footprint's +y edge (model -y)."""
    sig = [p for p in pads if p[0] and p[0][0] in "AB"]
    shell = {p[0]: p for p in pads if p[0].startswith("S")}
    pegs = [p for p in pads if not p[0]]
    cx = (min(p[1] for p in sig) + max(p[1] for p in sig)) / 2
    back, mouth = 3.65, -3.65                                     # model y of the body's back and the mouth
    shell_end = 3.2                                               # the shell stops short of the signal pads
    outer = stadium(cx, 1.63, 8.94, 3.26)
    inner = stadium(cx, 1.63, 8.44, 2.76)
    zx = lambda pts: [(z, x) for (x, z) in pts]
    m.prism("y", zx(outer), mouth, shell_end, STEEL, holes=[zx(inner)])
    m.prism("y", zx(inner), 1.2, back, BLACK)                     # the plastic body behind the tongue
    m.box(cx - 3.3, cx + 3.3, mouth + 0.45, 1.2, 1.28, 1.98, BLACK)  # the tongue
    for k in range(12):                                           # its contacts, top and bottom
        x = cx - 2.75 + 0.5 * k
        m.box(x - 0.12, x + 0.12, mouth + 0.65, -1.2, 1.98, 2.0, GOLD)
        m.box(x - 0.12, x + 0.12, mouth + 0.65, -1.2, 1.26, 1.28, GOLD)
    for (num, px, py, pw, ph, _) in sig:                         # SMD tails to the signal pads
        w = 0.25 if pw < 0.5 else 0.45
        m.box(px - w / 2, px + w / 2, shell_end, py + 0.45, 0.0, 0.12, GOLD)
    for (num, px, py, pw, ph, _) in shell.values():              # shell legs through the board
        s = 1 if px > cx else -1
        x0, x1 = sorted((cx + s * 4.47, cx + s * 4.17))
        L = 0.9 if ph > 1.8 else 0.7
        m.box(x0, x1, py - L / 2, py + L / 2, -0.8, 1.0, STEEL)
    for (num, px, py, pw, ph, _) in pegs:                         # plastic locating pegs
        m.cylinder(px, py, 0.3, -0.6, 0.05, BLACK, n=16)


def box_header(m, pads, pitch, length, width, shroud_w, height, base_h, wall, end, slot, slot_z,
               post, post_top, tht=None, tail=None):
    """A keyed box header, pins in two rows along y, the key slot in the odd-pin (pin 1) side wall.
    tht = depth of through-hole pins below the board; tail = (inner, tip, thickness) for SMD tails."""
    cx, cy = centre(pads)
    odd = -1 if [p for p in pads if p[0] == "1"][0][1] < cx else 1
    L2, W2, S2 = length / 2, width / 2, shroud_w / 2
    yi = L2 - end
    m.box(cx - W2, cx + W2, cy - L2, cy + L2, 0.0, base_h, BLACK)
    m.box(cx - S2, cx + S2, cy - L2, cy - yi, base_h, height, BLACK)
    m.box(cx - S2, cx + S2, cy + yi, cy + L2, base_h, height, BLACK)
    xs = sorted((cx - odd * S2, cx - odd * (S2 - wall)))           # the wall on the even side
    m.box(xs[0], xs[1], cy - yi, cy + yi, base_h, height, BLACK)
    xo = sorted((cx + odd * S2, cx + odd * (S2 - wall)))           # the odd side, with the slot
    m.box(xo[0], xo[1], cy - yi, cy + yi, base_h, slot_z, BLACK)
    m.box(xo[0], xo[1], cy - yi, cy - slot / 2, slot_z, height, BLACK)
    m.box(xo[0], xo[1], cy + slot / 2, cy + yi, slot_z, height, BLACK)
    p = post / 2
    rows = sorted({round(q[1], 4) for q in pads})
    for (num, px, py, pw, ph, _) in pads:
        if tht:
            m.box(px - p, px + p, py - p, py + p, -tht, post_top, GOLD)
            continue
        # SMD: posts on the row pitch, tails out to the pad
        s = 1 if px > cx else -1
        xpost = cx + s * pitch / 2
        m.box(xpost - p, xpost + p, py - p, py + p, base_h, post_top, GOLD)
        inner, tip, t = tail
        x0, x1 = sorted((cx + s * inner, cx + s * tip))
        m.box(x0, x1, py - p, py + p, 0.0, t, GOLD)


# footprint name -> builder, with the package's nominal sizes from each part's drawing (LEDs, button, headers,
# USB-C) or the JEDEC/EIA outline its datasheet follows (chips, SOT packages, QFN, crystal)
BUILDERS = {
    "RESC1005X35N": lambda m, p: chip(m, p, 1.0, 0.5, 0.35, 0.25, WHITE, top=BLACK, top_t=0.05),       # 0402 resistor
    "CAPC1005X35N": lambda m, p: chip(m, p, 1.0, 0.5, 0.5, 0.25, MLCC),                               # 0402 MLCC
    "CAPC1608X55N": lambda m, p: chip(m, p, 1.6, 0.8, 0.8, 0.35, MLCC),                               # 0603 10 uF
    "CAPC2012X70N": lambda m, p: chip(m, p, 2.0, 1.25, 1.25, 0.45, MLCC),                             # 0805 22 uF
    "LEDC1608X55N": lambda m, p: chip_led(m, p, 1.6, 0.8, 0.6, 0.28, BLUE_LENS),                       # KENTO KT-0603B
    "LEDC2012X70N": lambda m, p: chip_led(m, p, 2.0, 1.25, 0.85, 0.28, GREEN_LENS),                    # KENTO KT-0805G
    # TO-236AB: body 1.3 x 2.9, 2.37 tip to tip
    "SOT-23-3": lambda m, p: gullwing(m, p, 1.3, 2.9, 0.05, 1.05, 0.4, 0.13, 2.37, 0.45, 0.45),
    "SOT95P237X112-3N": lambda m, p: gullwing(m, p, 1.3, 2.9, 0.05, 1.05, 0.4, 0.13, 2.37, 0.45, 0.45),
    # MO-178AB (USBLC6-2SC6: 1.45 mm at most)
    "SOT-23-6": lambda m, p: gullwing(m, p, 1.6, 2.9, 0.05, 1.25, 0.4, 0.13, 2.8, 0.45, 0.5, dot=0.15),
    # Nexperia SOT363 (74LVC1T45GW): body 1.25 x 2.0, 2.1 tip to tip, 1.1 mm at most
    "SOT-363_SC-70-6": lambda m, p: gullwing(m, p, 1.25, 2.0, 0.05, 1.0, 0.22, 0.12, 2.1, 0.3, 0.4, dot=0.1),
    # SOT-223 (AMS1117): body 3.5 x 6.5, 7.0 tip to tip, 1.8 mm at most, the 3 mm tab on pin 4
    "SOT-223-3_TabPin2": lambda m, p: gullwing(m, p, 3.5, 6.5, 0.06, 1.7, 0.7, 0.28, 7.0, 0.9, 0.8, wide={"4": 3.0}),
    "QFN-28_4x4mm_P0.4mm_EP2.7mm": lambda m, p: qfn(m, p, 4.0, 0.75, 0.4, 0.2),                       # CH32V305GBU6
    "Crystal_SMD_3225-4Pin_3.2x2.5mm": lambda m, p: crystal(m, p, 3.2, 2.5, 0.7),                      # 3225, 0.7 tall
    "SW_XKB_TS-1187A": lambda m, p: tact_switch(m, p),
    "USB-C_HRO_TYPE-C-31-M-12": lambda m, p: usb_c(m, p),
    # Hong Cheng HC-JN127-4.9L-2x5PS-02A-Y: 12.65 x 5.8 base, 5.0 shroud 4.9 tall, 2.45 slot 3 mm deep, SMD tails
    # 6.5 mm tip to tip
    "IDC-Header_2x05_P1.27mm_SMD": lambda m, p: box_header(m, p, 1.27, 12.65, 5.8, 5.0, 4.9, 1.2, 0.8, 0.8, 2.45,
                                                           4.9 - 3.0, 0.4, 4.1, tail=(2.4, 3.25, 0.25)),
    # ZHOURI DC3-2.54-20PAS: 33.0 x 8.4, 8.6 tall, 4.5 slot, 0.64 mm pins 3.1 mm below
    "IDC-Header_2x10_P2.54mm_Vertical": lambda m, p: box_header(m, p, 2.54, 33.0, 8.4, 8.4, 8.6, 2.4, 1.1, 2.6, 4.5,
                                                                8.6 - 3.3, 0.64, 6.2, tht=3.1),
}


def check(model, fp):
    """Problems with a model, as text: every solid closed (each edge used once each way) and facing out (positive
    volume); each SMD pad under the foot of a metal part, no foot on two pads; each through-hole pad with a pin or
    peg inside its copper."""
    problems = []
    metal = (TIN, GOLD, STEEL)
    feet = []                                            # (x0, x1, y0, y1, metal, min z) of each solid's bottom
    for k, (faces, rgb) in enumerate(model.solids):
        uses, vol = {}, 0.0
        for loops in faces:
            ax = ay = az = 0.0
            for loop in loops:
                for i in range(len(loop)):
                    p = tuple(round(c, 6) for c in loop[i]); q = tuple(round(c, 6) for c in loop[(i + 1) % len(loop)])
                    uses[(p, q)] = uses.get((p, q), 0) + 1
                    ax += p[1] * q[2] - p[2] * q[1]; ay += p[2] * q[0] - p[0] * q[2]; az += p[0] * q[1] - p[1] * q[0]
            p0 = loops[0][0]
            vol += (p0[0] * ax + p0[1] * ay + p0[2] * az) / 6.0
        bad = [e for e, c in uses.items() if c != 1 or uses.get((e[1], e[0])) != 1]
        if bad:
            problems.append(f"solid {k}: {len(bad)} edges not shared once each way")
        if vol <= 0:
            problems.append(f"solid {k}: volume {vol:.4f} (faces point in)")
        pts = [p for loops in faces for loop in loops for p in loop]
        zmin = min(p[2] for p in pts)
        bottom = [p for p in pts if p[2] <= zmin + 1e-6]
        feet.append((min(p[0] for p in bottom), max(p[0] for p in bottom), min(p[1] for p in bottom),
                     max(p[1] for p in bottom), rgb in metal, zmin))
    pads = model_pads(fp)
    def overlap(f, x0, x1, y0, y1):
        return max(0.0, min(f[1], x1) - max(f[0], x0)) * max(0.0, min(f[3], y1) - max(f[2], y0))
    on = {}
    for (num, px, py, pw, ph, drill) in pads:
        x0, x1, y0, y1 = px - pw / 2, px + pw / 2, py - ph / 2, py + ph / 2
        if drill:
            pins = [f for f in feet if f[5] < -0.1 and x0 - 1e-6 <= f[0] and f[1] <= x1 + 1e-6 and y0 - 1e-6 <= f[2] and f[3] <= y1 + 1e-6]
            if not pins:
                problems.append(f"pad {num or 'peg'}: no pin through it")
            continue
        under = [i for i, f in enumerate(feet) if f[4] and f[5] <= 0.02 and overlap(f, x0, x1, y0, y1) > 1e-4]
        if not under:
            problems.append(f"pad {num}: nothing on it")
        for i in under:
            on.setdefault(i, []).append(num)
    for i, nums in on.items():
        if len(nums) > 1:
            problems.append(f"solid {i} sits on pads {nums}")
    return problems


def build(fp):
    m = Model()
    BUILDERS[fp["footprint"]](m, model_pads(fp))
    return m


if __name__ == "__main__":
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    fps = json.load(open(os.path.join(HERE, "footprints.json")))
    done, failed = {}, False
    for def_id, fp in fps.items():
        m = build(fp)
        problems = check(m, fp)
        failed |= bool(problems)
        name = fp["footprint"]
        if name not in done:
            path = os.path.join(out, name + ".step")
            write_step(m, path, name, f"probe-hs model for footprint {name}")
            done[name] = path
        print(f"{fp['ref']:4s} {name:34s} {len(m.solids):3d} solids  " + ("; ".join(problems) if problems else "checks pass"))
    sys.exit(1 if failed else 0)
