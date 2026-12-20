"""Write a STEP model of J2, Hong Cheng's HC-JN127-4.9L-2x5PS-02A-Y keyed 1.27 mm box header (LCSC C56143520).

JLCPCB's library has no model for this part, so this one is drawn from the maker's drawing (on LCSC's datasheet
page): body 12.65 mm long (B + 6.3, B = 6.35 for 10 pins), 5.8 mm wide at the base and 5.0 mm across the shroud,
4.9 mm tall, end walls 0.8 mm, a 2.45 mm polarising slot in the middle of one long side, 0.4 mm square contacts
at 1.27 mm, and SMD tails 6.5 mm tip to tip. The drawing doesn't mark pin 1; the slot is on the odd-pin side,
as on the footprint and on 2.54 mm box headers.

The model is in Waffle's frame for the footprint: footprint x, minus footprint y, z up from the board's top.
Every solid is an axis-aligned box, written as a plain B-rep (AP214), body black and contacts gold.

    python box_header.py <out.step>
"""
import math
import sys

BODY, GOLD = (0.10, 0.10, 0.10), (0.83, 0.66, 0.22)
H, BASE_Z = 4.9, 1.2            # overall height; the cavity floor and the top of the 5.8 mm base
L2, W2, S2 = 6.325, 2.9, 2.5     # half length, half base width, half shroud width
WALL, END = 0.8, 0.8             # side and end wall thickness
SLOT2, SLOT_Z = 1.225, H - 3.0   # half slot length; the slot runs 3 mm down from the top
PITCH, ROW2, POST = 1.27, 0.635, 0.4
POST_TOP, TAIL_Z, TAIL_TIP, TAIL_IN = H - 0.8, 0.25, 3.25, 2.4


def boxes():
    """(x0, x1, y0, y1, z0, z1, colour) in footprint coordinates (+y down the footprint)."""
    yi = L2 - END
    out = [
        (-W2, W2, -L2, L2, 0.0, BASE_Z, BODY),                    # base
        (-S2, S2, -L2, -yi, BASE_Z, H, BODY),                     # end walls
        (-S2, S2, yi, L2, BASE_Z, H, BODY),
        (S2 - WALL, S2, -yi, yi, BASE_Z, H, BODY),                # even-side wall
        (-S2, -S2 + WALL, -yi, yi, BASE_Z, SLOT_Z, BODY),         # odd-side wall, below the slot
        (-S2, -S2 + WALL, -yi, -SLOT2, SLOT_Z, H, BODY),          # and either side of it
        (-S2, -S2 + WALL, SLOT2, yi, SLOT_Z, H, BODY),
    ]
    p = POST / 2
    for k in range(5):
        y = -2 * PITCH + k * PITCH                                # pins 1/2 at the top (-y), 9/10 at the bottom
        for side in (-1, 1):                                      # -1: odd pins, +1: even pins
            x = side * ROW2
            out.append((x - p, x + p, y - p, y + p, BASE_Z, POST_TOP, GOLD))
            x0, x1 = sorted((side * TAIL_IN, side * TAIL_TIP))
            out.append((x0, x1, y - p, y + p, 0.0, TAIL_Z, GOLD))
    return out


class Step:
    def __init__(self):
        self.lines, self.n = [], 0

    def add(self, text):
        self.n += 1
        self.lines.append(f"#{self.n}={text};")
        return self.n


def f(v):
    s = f"{v:.6f}".rstrip("0")
    return s + "0" if s.endswith(".") else s


def write(path):
    st = Step()
    ctx_app = st.add("APPLICATION_CONTEXT('automotive design')")
    st.add(f"APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000,#{ctx_app})")
    pctx = st.add(f"PRODUCT_CONTEXT('',#{ctx_app},'mechanical')")
    prod = st.add(f"PRODUCT('HC-JN127-4.9L-2x5PS-02A-Y','HC-JN127-4.9L-2x5PS-02A-Y','keyed 1.27 mm 2x5 SMD box header',(#{pctx}))")
    st.add(f"PRODUCT_RELATED_PRODUCT_CATEGORY('part',$,(#{prod}))")
    pdf = st.add(f"PRODUCT_DEFINITION_FORMATION('','',#{prod})")
    pdc = st.add(f"PRODUCT_DEFINITION_CONTEXT('part definition',#{ctx_app},'design')")
    pd = st.add(f"PRODUCT_DEFINITION('design','',#{pdf},#{pdc})")
    pds = st.add(f"PRODUCT_DEFINITION_SHAPE('','',#{pd})")
    lu = st.add("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))")
    au = st.add("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.))")
    su = st.add("(NAMED_UNIT(*)SI_UNIT($,.STERADIAN.)SOLID_ANGLE_UNIT())")
    unc = st.add(f"UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06),#{lu},'distance_accuracy_value','confusion accuracy')")
    gctx = st.add(f"(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#{unc}))"
                  f"GLOBAL_UNIT_ASSIGNED_CONTEXT((#{lu},#{au},#{su}))REPRESENTATION_CONTEXT('3D','3D'))")
    o = st.add("CARTESIAN_POINT('',(0.,0.,0.))")
    oz = st.add("DIRECTION('',(0.,0.,1.))")
    ox = st.add("DIRECTION('',(1.,0.,0.))")
    origin = st.add(f"AXIS2_PLACEMENT_3D('',#{o},#{oz},#{ox})")

    colour_style = {}
    def style(rgb):
        if rgb not in colour_style:
            c = st.add(f"COLOUR_RGB('',{f(rgb[0])},{f(rgb[1])},{f(rgb[2])})")
            fc = st.add(f"FILL_AREA_STYLE_COLOUR('',#{c})")
            fa = st.add(f"FILL_AREA_STYLE('',(#{fc}))")
            sf = st.add(f"SURFACE_STYLE_FILL_AREA(#{fa})")
            ss = st.add(f"SURFACE_SIDE_STYLE('',(#{sf}))")
            su_ = st.add(f"SURFACE_STYLE_USAGE(.BOTH.,#{ss})")
            colour_style[rgb] = st.add(f"PRESENTATION_STYLE_ASSIGNMENT((#{su_}))")
        return colour_style[rgb]

    solids, styled = [], []
    for (x0, x1, y0, y1, z0, z1, rgb) in boxes():
        y0, y1 = -y1, -y0                                         # into Waffle's model frame
        corner = {}
        for i, x in enumerate((x0, x1)):
            for j, y in enumerate((y0, y1)):
                for k, z in enumerate((z0, z1)):
                    corner[(i, j, k)] = (x, y, z)
        vid = {key: st.add(f"VERTEX_POINT('',#{st.add(f'CARTESIAN_POINT({chr(39)}{chr(39)},({f(p[0])},{f(p[1])},{f(p[2])}))')})")
               for key, p in corner.items()}
        edges = {}
        def edge(a, b):
            k = frozenset((a, b))
            if k not in edges:
                pa, pb = corner[a], corner[b]
                d = [pb[i] - pa[i] for i in range(3)]
                ln = sum(c * c for c in d) ** 0.5
                pt = st.add(f"CARTESIAN_POINT('',({f(pa[0])},{f(pa[1])},{f(pa[2])}))")
                dr = st.add(f"DIRECTION('',({f(d[0] / ln)},{f(d[1] / ln)},{f(d[2] / ln)}))")
                vec = st.add(f"VECTOR('',#{dr},{f(ln)})")
                line = st.add(f"LINE('',#{pt},#{vec})")
                edges[k] = (st.add(f"EDGE_CURVE('',#{vid[a]},#{vid[b]},#{line},.T.)"), a)
            e, start = edges[k]
            return st.add(f"ORIENTED_EDGE('',*,*,#{e},{'.T.' if start == a else '.F.'})")
        faces = []
        for axis in range(3):
            for side in (0, 1):
                n = [0, 0, 0]; n[axis] = 1 if side else -1
                keys = [k for k in corner if k[axis] == side]
                u_axis, v_axis = [a for a in range(3) if a != axis]
                # order the four corners counter-clockwise about the outward normal
                def ang(k):
                    du, dv = k[u_axis] - 0.5, k[v_axis] - 0.5
                    s = n[axis] * (1 if (u_axis, v_axis) in ((0, 1), (1, 2), (2, 0)) else -1)
                    return math.atan2(dv * s, du)
                ring = sorted(keys, key=ang)
                loop = [edge(ring[i], ring[(i + 1) % 4]) for i in range(4)]
                el = st.add(f"EDGE_LOOP('',({','.join('#%d' % x for x in loop)}))")
                fb = st.add(f"FACE_OUTER_BOUND('',#{el},.T.)")
                p0 = corner[ring[0]]
                ref = [0, 0, 0]; ref[u_axis] = 1
                pp = st.add(f"CARTESIAN_POINT('',({f(p0[0])},{f(p0[1])},{f(p0[2])}))")
                nd = st.add(f"DIRECTION('',({f(n[0])},{f(n[1])},{f(n[2])}))")
                rd = st.add(f"DIRECTION('',({f(ref[0])},{f(ref[1])},{f(ref[2])}))")
                plane = st.add(f"PLANE('',#{st.add(f'AXIS2_PLACEMENT_3D({chr(39)}{chr(39)},#{pp},#{nd},#{rd})')})")
                faces.append(st.add(f"ADVANCED_FACE('',(#{fb}),#{plane},.T.)"))
        shell = st.add(f"CLOSED_SHELL('',({','.join('#%d' % x for x in faces)}))")
        solid = st.add(f"MANIFOLD_SOLID_BREP('',#{shell})")
        solids.append(solid)
        styled.append(st.add(f"STYLED_ITEM('color',(#{style(rgb)}),#{solid})"))
    rep = st.add(f"ADVANCED_BREP_SHAPE_REPRESENTATION('',(#{origin},{','.join('#%d' % s for s in solids)}),#{gctx})")
    st.add(f"SHAPE_DEFINITION_REPRESENTATION(#{pds},#{rep})")
    st.add(f"MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',({','.join('#%d' % s for s in styled)}),#{gctx})")
    head = ["ISO-10303-21;", "HEADER;",
            "FILE_DESCRIPTION(('HC-JN127-4.9L-2x5PS-02A-Y, keyed 1.27 mm 2x5 SMD box header'),'2;1');",
            "FILE_NAME('HC-JN127-4.9L-2x5PS-02A-Y.step','2026-12-20T00:00:00',(''),(''),'box_header.py','','');",
            "FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));", "ENDSEC;", "DATA;"]
    open(path, "w", encoding="ascii", newline="\n").write("\n".join(head + st.lines + ["ENDSEC;", "END-ISO-10303-21;", ""]))
    return len(solids)


if __name__ == "__main__":
    print(write(sys.argv[1]), "solids")
