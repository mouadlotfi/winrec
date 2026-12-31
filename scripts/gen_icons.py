#!/usr/bin/env python3
"""Generate src/icons_gen.rs from ShareX Modern SVG icons (GPL-3.0).

Usage: gen_icons.py <ShareX.Icons/Modern dir> <out.rs>
Curves are flattened; runtime only builds D2D line geometries.
"""
import math
import os
import re
import sys
import xml.etree.ElementTree as ET

ICONS = {
    "circle": "app.circle",
    "circle_play": "app.circle-play",
    "circle_stop": "app.circle-stop",
    "pause": "app.pause",
    "play": "app.play",
    "stop": "app.stop",
    "reset": "app.reset",
    "close": "app.close",
    "volume": "app.volume",
    "mute": "app.mute",
    "microphone": "app.microphone",
    "microphone_off": "app.microphone-off",
    "webcam": "app.webcam",
    "webcam_off": "app.webcam-off",
    "pointer": "app.pointer",
    "pointer_click": "app.pointer-click",
    "timer": "app.timer",
    "timer_off": "app.timer-off",
    "settings": "app.settings",
    "grip": "app.grip",
    "chevron_down": "app.chevron-down",
    "refresh": "app.refresh",
    "check": "app.check",
}

NUM_RE = re.compile(r"[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?")


def nums(s):
    return [float(x) for x in NUM_RE.findall(s or "")]


def arc_to_cubics(x1, y1, rx, ry, phi_deg, large, sweep, x2, y2):
    if (x1 == x2 and y1 == y2):
        return []
    rx, ry = abs(rx), abs(ry)
    if rx == 0 or ry == 0:
        return [(x2, y2)]
    phi = math.radians(phi_deg % 360.0)
    cphi, sphi = math.cos(phi), math.sin(phi)
    dx, dy = (x1 - x2) / 2.0, (y1 - y2) / 2.0
    x1p = cphi * dx + sphi * dy
    y1p = -sphi * dx + cphi * dy
    lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry)
    if lam > 1:
        k = math.sqrt(lam)
        rx *= k
        ry *= k
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    num = rx * rx * ry * ry - den
    if den == 0:
        return [(x2, y2)]
    coef = math.sqrt(max(0.0, num / den))
    if bool(large) == bool(sweep):
        coef = -coef
    cxp = coef * (rx * y1p / ry)
    cyp = coef * (-ry * x1p / rx)
    cx = cphi * cxp - sphi * cyp + (x1 + x2) / 2.0
    cy = sphi * cxp + cphi * cyp + (y1 + y2) / 2.0

    def angle(ux, uy, vx, vy):
        dot = ux * vx + uy * vy
        mag = math.hypot(ux, uy) * math.hypot(vx, vy)
        if mag == 0:
            return 0.0
        a = math.acos(max(-1.0, min(1.0, dot / mag)))
        if ux * vy - uy * vx < 0:
            a = -a
        return a

    t1 = angle(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    segs = max(1, int(math.ceil(abs(dt) / (math.pi / 2))))
    step = dt / segs
    out = []
    for i in range(segs):
        t0 = t1 + i * step
        t1n = t0 + step
        alpha = 4.0 / 3.0 * math.tan(step / 4.0)

        def pt(t):
            ct, st = math.cos(t), math.sin(t)
            return (cx + rx * ct * cphi - ry * st * sphi, cy + rx * ct * sphi + ry * st * cphi)

        def der(t):
            ct, st = math.cos(t), math.sin(t)
            return (-rx * st * cphi - ry * ct * sphi, -rx * st * sphi + ry * ct * cphi)

        p0, p3 = pt(t0), pt(t1n)
        d0, d3 = der(t0), der(t1n)
        c1 = (p0[0] + alpha * d0[0], p0[1] + alpha * d0[1])
        c2 = (p3[0] - alpha * d3[0], p3[1] - alpha * d3[1])
        out.append(("C", c1[0], c1[1], c2[0], c2[1], p3[0], p3[1]))
    return out


def parse_path(d):
    """Return list of commands: ('M',x,y) ('L',x,y) ('C',6 floats) ('Z',)."""
    toks = re.findall(r"[A-Za-z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?", d or "")
    i = 0
    cmd = None
    x = y = 0.0
    sx = sy = 0.0
    out = []
    prev_c2 = None
    prev_q = None

    def take(k):
        nonlocal i
        vals = [float(t) for t in toks[i:i + k]]
        i += k
        return vals

    def is_num(t):
        return not t.isalpha()

    while i < len(toks):
        if toks[i].isalpha():
            cmd = toks[i]
            i += 1
            if cmd in "Zz":
                out.append(("Z",))
                x, y = sx, sy
                prev_c2 = prev_q = None
                continue
        if not is_num(toks[i]):
            raise ValueError("bad path " + d)
        rel = cmd.islower()
        c = cmd.upper()
        if c == "M":
            nx, ny = take(2)
            if rel:
                nx += x
                ny += y
            x, y = nx, ny
            sx, sy = x, y
            out.append(("M", x, y))
            cmd = "l" if rel else "L"
            prev_c2 = prev_q = None
        elif c == "L":
            nx, ny = take(2)
            if rel:
                nx += x
                ny += y
            x, y = nx, ny
            out.append(("L", x, y))
            prev_c2 = prev_q = None
        elif c == "H":
            nx = take(1)[0]
            x = nx + (x if rel else 0)
            out.append(("L", x, y))
            prev_c2 = prev_q = None
        elif c == "V":
            ny = take(1)[0]
            y = ny + (y if rel else 0)
            out.append(("L", x, y))
            prev_c2 = prev_q = None
        elif c == "C":
            v = take(6)
            if rel:
                v = [v[0] + x, v[1] + y, v[2] + x, v[3] + y, v[4] + x, v[5] + y]
            out.append(("C", *v))
            prev_c2 = (v[2], v[3])
            prev_q = None
            x, y = v[4], v[5]
        elif c == "S":
            v = take(4)
            if rel:
                v = [v[0] + x, v[1] + y, v[2] + x, v[3] + y]
            c1 = (2 * x - prev_c2[0], 2 * y - prev_c2[1]) if prev_c2 else (x, y)
            out.append(("C", c1[0], c1[1], *v))
            prev_c2 = (v[0], v[1])
            prev_q = None
            x, y = v[2], v[3]
        elif c in ("Q", "T"):
            if c == "Q":
                v = take(4)
                if rel:
                    v = [v[0] + x, v[1] + y, v[2] + x, v[3] + y]
                qx, qy, ex, ey = v
            else:
                v = take(2)
                if rel:
                    v = [v[0] + x, v[1] + y]
                qx, qy = (2 * x - prev_q[0], 2 * y - prev_q[1]) if prev_q else (x, y)
                ex, ey = v
            c1 = (x + 2.0 / 3.0 * (qx - x), y + 2.0 / 3.0 * (qy - y))
            c2 = (ex + 2.0 / 3.0 * (qx - ex), ey + 2.0 / 3.0 * (qy - ey))
            out.append(("C", c1[0], c1[1], c2[0], c2[1], ex, ey))
            prev_q = (qx, qy)
            prev_c2 = None
            x, y = ex, ey
        elif c == "A":
            v = take(7)
            rx, ry, rot, large, sweep, ex, ey = v
            if rel:
                ex += x
                ey += y
            segs = arc_to_cubics(x, y, rx, ry, rot, large, sweep, ex, ey)
            for seg in segs:
                if seg[0] == "C":
                    out.append(seg)
                else:
                    out.append(("L", seg[0], seg[1]))
            x, y = ex, ey
            prev_c2 = prev_q = None
        else:
            raise ValueError(f"unsupported command {cmd} in {d}")
    return out


K = 0.5522847498307936


def ellipse_cmds(cx, cy, rx, ry):
    return [
        ("M", cx + rx, cy),
        ("C", cx + rx, cy + K * ry, cx + K * rx, cy + ry, cx, cy + ry),
        ("C", cx - K * rx, cy + ry, cx - rx, cy + K * ry, cx - rx, cy),
        ("C", cx - rx, cy - K * ry, cx - K * rx, cy - ry, cx, cy - ry),
        ("C", cx + K * rx, cy - ry, cx + rx, cy - K * ry, cx + rx, cy),
        ("Z",),
    ]


def round_rect_cmds(x, y, w, h, rx, ry):
    rx = min(rx, w / 2)
    ry = min(ry, h / 2)
    if rx <= 0 or ry <= 0:
        return [("M", x, y), ("L", x + w, y), ("L", x + w, y + h), ("L", x, y + h), ("Z",)]
    kx, ky = rx * K, ry * K
    return [
        ("M", x + rx, y),
        ("L", x + w - rx, y),
        ("C", x + w - rx + kx, y, x + w, y + ry - ky, x + w, y + ry),
        ("L", x + w, y + h - ry),
        ("C", x + w, y + h - ry + ky, x + w - rx + kx, y + h, x + w - rx, y + h),
        ("L", x + rx, y + h),
        ("C", x + rx - kx, y + h, x, y + h - ry + ky, x, y + h - ry),
        ("L", x, y + ry),
        ("C", x, y + ry - ky, x + rx - kx, y, x + rx, y),
        ("Z",),
    ]


def flatten(cmds, tol=0.04):
    """Flatten cubics into line commands."""
    out = []
    cx = cy = 0.0
    for c in cmds:
        if c[0] == "M":
            out.append(("M", c[1], c[2]))
            cx, cy = c[1], c[2]
        elif c[0] == "L":
            out.append(("L", c[1], c[2]))
            cx, cy = c[1], c[2]
        elif c[0] == "C":
            x1, y1, x2, y2, x3, y3 = c[1:]
            length = math.hypot(x1 - cx, y1 - cy) + math.hypot(x2 - x1, y2 - y1) + math.hypot(x3 - x2, y3 - y2)
            n = max(2, min(48, int(math.ceil(length / 0.9))))
            # Use a finer step for sharper curves.
            n = max(n, int(math.ceil(length / 0.6)))
            for i in range(1, n + 1):
                t = i / n
                u = 1 - t
                px = u * u * u * cx + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * x3
                py = u * u * u * cy + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * y3
                out.append(("L", px, py))
            cx, cy = x3, y3
        elif c[0] == "Z":
            out.append(("Z",))
    return out


class Style:
    def __init__(self, **kw):
        self.fill = kw.get("fill", "none")
        self.stroke = kw.get("stroke", "none")
        self.sw = float(kw.get("stroke-width", "1"))
        self.opacity = float(kw.get("opacity", "1"))


def inherited_style(parent, el):
    st = Style()
    for k in ("fill", "stroke", "stroke-width", "opacity"):
        if k in parent:
            setattr(st, "sw" if k == "stroke-width" else k, parent[k])
    if "fill" in el.attrib:
        st.fill = el.attrib["fill"]
    if "stroke" in el.attrib:
        st.stroke = el.attrib["stroke"]
    if "stroke-width" in el.attrib:
        st.sw = float(el.attrib["stroke-width"])
    if "opacity" in el.attrib:
        st.opacity = float(el.attrib["opacity"])
    return st


def convert_icon(path):
    tree = ET.parse(path)
    root = tree.getroot()

    def strip_ns(tag):
        return tag.split("}")[-1]

    root_attrs = dict(root.attrib)
    prims = []
    has_mask = False

    def walk(el, parent_attrs, in_defs=False):
        nonlocal has_mask
        tag = strip_ns(el.tag)
        if tag == "defs":
            return
        if tag in ("svg", "g"):
            attrs = dict(parent_attrs)
            for k in ("fill", "stroke", "stroke-width", "opacity"):
                if k in el.attrib:
                    attrs[k] = el.attrib[k]
            if el.attrib.get("mask"):
                has_mask = True
            for ch in el:
                walk(ch, attrs)
            return
        # shape: merge inherited + own
        attrs = dict(parent_attrs)
        for k in ("fill", "stroke", "stroke-width"):
            if k in el.attrib:
                attrs[k] = el.attrib[k]
        fill = attrs.get("fill", "none")
        stroke = attrs.get("stroke", "none")
        sw = float(attrs.get("stroke-width", "1"))
        cmds = []
        if tag == "path":
            cmds = parse_path(el.attrib.get("d", ""))
        elif tag == "circle":
            cmds = ellipse_cmds(float(el.attrib.get("cx", 0)), float(el.attrib.get("cy", 0)),
                                float(el.attrib.get("r", 0)), float(el.attrib.get("r", 0)))
        elif tag == "ellipse":
            cmds = ellipse_cmds(float(el.attrib.get("cx", 0)), float(el.attrib.get("cy", 0)),
                                float(el.attrib.get("rx", 0)), float(el.attrib.get("ry", 0)))
        elif tag == "rect":
            x = float(el.attrib.get("x", 0))
            y = float(el.attrib.get("y", 0))
            w = float(el.attrib.get("width", 0))
            h = float(el.attrib.get("height", 0))
            rx = float(el.attrib.get("rx", el.attrib.get("ry", 0)))
            ry = float(el.attrib.get("ry", el.attrib.get("rx", 0)))
            cmds = round_rect_cmds(x, y, w, h, rx, ry)
        elif tag == "line":
            cmds = [("M", float(el.attrib.get("x1", 0)), float(el.attrib.get("y1", 0))),
                    ("L", float(el.attrib.get("x2", 0)), float(el.attrib.get("y2", 0)))]
        elif tag in ("polyline", "polygon"):
            pts = nums(el.attrib.get("points", ""))
            if len(pts) >= 2:
                cmds = [("M", pts[0], pts[1])] + [("L", pts[i], pts[i + 1]) for i in range(2, len(pts) - 1, 2)]
                if tag == "polygon":
                    cmds.append(("Z",))
        if not cmds:
            return
        cmds = flatten(cmds)
        prims.append((cmds, fill != "none", stroke != "none", sw))

    walk(root, root_attrs)
    return prims, has_mask


def fmt(v):
    if abs(v - round(v)) < 0.0001:
        return f"{int(round(v))}.0"
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    if s in ("-0", ""):
        return "0.0"
    if "." not in s:
        s += ".0"
    return s


def emit_cmds(cmds):
    parts = []
    for c in cmds:
        if c[0] == "M":
            parts.append(f"M({fmt(c[1])},{fmt(c[2])})")
        elif c[0] == "L":
            parts.append(f"L({fmt(c[1])},{fmt(c[2])})")
        elif c[0] == "Z":
            parts.append("Z")
    return ", ".join(parts)


def main():
    src = sys.argv[1] if len(sys.argv) > 1 else "/tmp/sharex_src/ShareX.Icons/Modern"
    out = sys.argv[2] if len(sys.argv) > 2 else "src/icons_gen.rs"
    lines = [
        "// Generated by scripts/gen_icons.py from ShareX ShareX.Icons/Modern (GPL-3.0).",
        "// Do not edit by hand; see LICENSE and README attribution.",
        "",
        "use crate::gfx::{IconDef, M, L, Z};",
        "",
    ]
    for name, base in ICONS.items():
        prims, has_mask = convert_icon(os.path.join(src, base + ".svg"))
        lines.append(f"pub static {name.upper()}: IconDef = IconDef {{")
        lines.append(f"    slash: {'true' if has_mask else 'false'},")
        lines.append("    prims: &[")
        for cmds, fill, stroke, sw in prims:
            lines.append(f"        (&[{emit_cmds(cmds)}], {'true' if fill else 'false'}, {'true' if stroke else 'false'}, {fmt(sw)}),")
        lines.append("    ],")
        lines.append("};")
        lines.append("")
    with open(out, "w") as f:
        f.write("\n".join(lines))
    print(f"wrote {out}: {len(ICONS)} icons, {os.path.getsize(out)} bytes")


if __name__ == "__main__":
    main()
