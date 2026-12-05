#!/usr/bin/env python3
"""Draws the tray / menu bar icons into app/assets/tray/<set>-<px>.png and checks them.

Each PNG is a strip of the 8 icons side by side, in COMBOS order. Every grid is hand-tuned in
whole pixels: Windows and Linux are pixel art (no anti-aliasing); the Mac is a template (black +
alpha) on the @2x grid. Needs rsvg-convert and ImageMagick 7 (`magick`); only run it to change the
art, then commit the PNGs.  Usage: python3 build/tray-icons.py
"""
import os, subprocess, sys, tempfile

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(REPO, "app", "assets", "tray")

STATES = ["checking", "running", "partly", "stopped"]
COMBOS = [(s, False) for s in STATES] + [(s, True) for s in STATES]

# cols: column widths left to right (outer plate, stub, inner plate, bar, inner, stub, outer);
# h: heights (inner plate, outer plate, bar), all on one axis; y: the dumbbell's top row without
# and with a status badge; badge: disc diameter d at its top-left corner, moat, and the knocked-out
# glyph rects (badge-local x, y, w, h); dot: the update dot. On Windows and Linux a badge always
# wins over the dot: there is no room for both without cutting a plate to a stub. With the dot
# alone, the dumbbell moves down just enough that the dot's moat cuts nothing.
GRIDS = {
    ("win", 16): dict(cols=[2, 1, 2, 6, 2, 1, 2], x0=0, h=(10, 6, 2), y=dict(plain=3, badge=0),
                      badge=dict(d=9, at=(7, 7), moat=1, bang=[(4, 2, 1, 3), (4, 6, 1, 1)], stop=[(2, 4, 5, 1)]),
                      dot=dict(d=5, at=(11, 0), moat=1)),
    # 18 and 28 are only shipped doubled or quadrupled (36, 56, 72 px: 225 %, 350 %, 450 %), and 28 as
    # itself at 175 %.
    ("win", 18): dict(cols=[2, 1, 2, 8, 2, 1, 2], x0=0, h=(10, 6, 2), y=dict(plain=4, badge=1),
                      badge=dict(d=9, at=(9, 9), moat=1, bang=[(4, 2, 1, 3), (4, 6, 1, 1)], stop=[(2, 4, 5, 1)]),
                      dot=dict(d=5, at=(13, 0), moat=1)),
    ("win", 28): dict(cols=[4, 1, 4, 10, 4, 1, 4], x0=0, h=(18, 10, 4), y=dict(plain=5, badge=5),
                      badge=dict(d=12, at=(16, 16), moat=1, bang=[(5, 2, 2, 5), (5, 8, 2, 2)], stop=[(2, 5, 8, 2)]),
                      dot=dict(d=8, at=(20, 0), moat=1)),
    ("win", 20): dict(cols=[2, 1, 3, 8, 3, 1, 2], x0=0, h=(12, 8, 2), y=dict(plain=4, badge=3),
                      badge=dict(d=9, at=(11, 11), moat=1, bang=[(4, 2, 1, 3), (4, 6, 1, 1)], stop=[(2, 4, 5, 1)]),
                      dot=dict(d=6, at=(14, 0), moat=1)),
    ("win", 24): dict(cols=[3, 1, 3, 10, 3, 1, 3], x0=0, h=(14, 8, 2), y=dict(plain=5, badge=5),
                      badge=dict(d=10, at=(14, 14), moat=1, bang=[(4, 2, 2, 4), (4, 7, 2, 2)], stop=[(2, 4, 6, 2)]),
                      dot=dict(d=7, at=(17, 0), moat=1)),
    ("win", 32): dict(cols=[4, 2, 4, 12, 4, 2, 4], x0=0, h=(20, 12, 4), y=dict(plain=6, badge=6),
                      badge=dict(d=12, at=(20, 20), moat=2, bang=[(5, 2, 2, 5), (5, 8, 2, 2)], stop=[(2, 5, 8, 2)]),
                      dot=dict(d=9, at=(23, 0), moat=2)),
    # KDE's 22 px tray grid; it ships doubled (44) like GNOME's 16 does (32).
    ("linux", 22): dict(cols=[2, 1, 3, 8, 3, 1, 2], x0=1, h=(12, 8, 2), y=dict(plain=5, badge=5),
                        badge=dict(d=9, at=(13, 13), moat=1, bang=[(4, 2, 1, 3), (4, 6, 1, 1)], stop=[(2, 4, 5, 1)]),
                        dot=dict(d=6, at=(16, 0), moat=1)),
    # Template on the @2x grid (1 px = 0.5 pt). Even edges keep the @1x downsample crisp.
    ("mac", 44): dict(cols=[4, 2, 6, 16, 6, 2, 4], x0=2, h=(20, 12, 4), y=dict(plain=12, badge=12), aa=True,
                      badge=dict(d=14, at=(30, 26), moat=2, bang=[(6, 2, 2, 6), (6, 10, 2, 2)], stop=[(2, 6, 10, 2)]),
                      dot=dict(d=8, at=(36, 2), moat=2), dot_with_badge=True),
}
GRIDS[("linux", 16)] = GRIDS[("win", 16)]  # GNOME draws tray icons at 16 px

# Badge glyphs are holes, so a badge's contrast is its fill against the bar.
SETS = {
    "macos":         dict(grid="mac", ink="#000000", dim=0.58, partly="#000000", stopped="#000000", update="#000000"),
    "windows-light": dict(grid="win", ink="#1B1B1B", dim=0.5, partly="#9D5D00", stopped="#C42B1C", update="#005FB8"),
    "windows-dark":  dict(grid="win", ink="#FFFFFF", dim=0.5, partly="#FCE100", stopped="#FF6B6B", update="#60CDFF"),
    "linux-light":   dict(grid="linux", ink="#232629", dim=0.6, partly="#B45309", stopped="#C01C28", update="#1C71D8"),
    "linux-dark":    dict(grid="linux", ink="#FFFFFF", dim=0.5, partly="#F67400", stopped="#FF6B6B", update="#3DAEE9"),
}
# The bars each set must reach 3:1 on (WCAG non-text contrast). The Mac's ink is what macOS draws.
BARS = {
    "macos": [("#F5F5F5", "#262626"), ("#2A2A2A", "#FFFFFF")],
    "windows-light": [("#F3F3F3", None), ("#E0E0E0", None)],
    "windows-dark": [("#202020", None), ("#2D2D2D", None)],
    "linux-light": [("#FAFAFB", None), ("#EFF0F1", None)],
    "linux-dark": [("#000000", None), ("#31363B", None), ("#202326", None)],
}
# What ships: (set, grid px, shipped px). Linux ships its 1x grids doubled pixel for pixel, so
# a 2:1 downscale (GNOME at 16, KDE at 22) gives back the hand-tuned 1x art exactly.
SHIP = [("macos", 44, 44)] + [(f"windows-{t}", px, px) for t in ("light", "dark") for px in (16, 18, 20, 24, 28, 32)] \
    + [(f"linux-{t}", px, px * 2) for t in ("light", "dark") for px in (16, 22)]


def disc_rows(d):
    """A pixel disc of diameter d as (row, first column, width): pixel centres inside the circle."""
    r, rows = d / 2, []
    for y in range(d):
        xs = [x for x in range(d) if (x + 0.5 - r) ** 2 + (y + 0.5 - r) ** 2 <= r * r + 0.25]
        rows.append((y, xs[0], len(xs)))
    return rows


def dumbbell(g, y0):
    inner, outer, bar = g["h"]
    c, x, xs = g["cols"], g["x0"], []
    for w in c:
        xs.append(x)
        x += w
    yo, yb = y0 + (inner - outer) // 2, y0 + (inner - bar) // 2
    return [(xs[1], yb, xs[6] - xs[1], bar),  # the bar runs between the outer plates, as in the logo
            (xs[0], yo, c[0], outer), (xs[6], yo, c[6], outer), (xs[2], y0, c[2], inner), (xs[4], y0, c[4], inner)]


def svg(g, size, st, state, update):
    aa, badge = g.get("aa", False), state in ("partly", "stopped")
    dot = g["dot"] if update and (not badge or g.get("dot_with_badge")) else None
    y0 = g["y"]["badge" if badge else "plain"]
    if dot and not badge and not aa:
        y0 = max(y0, dot["at"][1] + dot["d"] + dot["moat"])
    rects = dumbbell(g, y0)
    assert max(y + h for _, y, _, h in rects) <= size, ("the dumbbell runs off the icon", size, state, update)

    def moat(spec):  # round on the Mac; elsewhere a square cut that takes a plate's full width
        (ax, ay), d, m = spec["at"], spec["d"], spec["moat"]
        if aa:
            return f'<circle cx="{ax + d / 2:g}" cy="{ay + d / 2:g}" r="{d / 2 + m:g}"/>'
        x1, y1, x2, y2 = ax - m, ay - m, ax + d + m, ay + d + m
        for px, py, pw, ph in rects[1:]:
            if py < y2 and py + ph > y1 and px < x2 and px + pw > x1:
                assert spec is not g.get("dot"), ("the update dot cuts a plate", size, state)
                x1, x2 = min(x1, px), max(x2, px + pw)
        return f'<rect x="{x1}" y="{y1}" width="{x2 - x1}" height="{y2 - y1}"/>'

    def disc(spec):
        (ax, ay), d = spec["at"], spec["d"]
        if aa:
            return f'<circle cx="{ax + d / 2:g}" cy="{ay + d / 2:g}" r="{d / 2:g}"/>'
        return '<path d="' + "".join(f"M{ax + x0} {ay + y}h{w}v1h-{w}z" for y, x0, w in disc_rows(d)) + '"/>'

    cuts = ([moat(g["badge"])] if badge else []) + ([moat(dot)] if dot else [])
    full = f'maskUnits="userSpaceOnUse" x="0" y="0" width="{size}" height="{size}"><rect width="{size}" height="{size}" fill="#fff"/>'
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}"><defs>']
    if cuts:
        out.append(f'<mask id="moat" {full}<g fill="#000">{"".join(cuts)}</g></mask>')
    if badge:
        ax, ay = g["badge"]["at"]
        holes = "".join(f'<rect x="{ax + x}" y="{ay + y}" width="{w}" height="{h}"/>'
                        for x, y, w, h in g["badge"]["bang" if state == "partly" else "stop"])
        out.append(f'<mask id="glyph" {full}<g fill="#000" shape-rendering="crispEdges">{holes}</g></mask>')
    out.append("</defs>")
    op = f' opacity="{st["dim"]}"' if state in ("checking", "stopped") else ""  # one group: overlaps stay even
    out.append(f'<g fill="{st["ink"]}"{op}{" mask=\"url(#moat)\"" if cuts else ""} shape-rendering="crispEdges">'
               + "".join(f'<rect x="{x}" y="{y}" width="{w}" height="{h}"/>' for x, y, w, h in rects) + "</g>")
    crisp = "" if aa else ' shape-rendering="crispEdges"'
    if badge:
        out.append(f'<g fill="{st[state]}" mask="url(#glyph)"{crisp}>{disc(g["badge"])}</g>')
    if dot:
        out.append(f'<g fill="{st["update"]}"{crisp}>{disc(dot)}</g>')
    return "".join(out) + "</svg>\n"


def run(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True, check=True).stdout


def luminance(hex_):
    def ch(v):
        v /= 255
        return v / 12.92 if v <= 0.03928 else ((v + 0.055) / 1.055) ** 2.4
    r, g, b = (int(hex_[i:i + 2], 16) for i in (1, 3, 5))
    return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)


def over(fg, bg, a):
    mix = (round(int(fg[i:i + 2], 16) * a + int(bg[i:i + 2], 16) * (1 - a)) for i in (1, 3, 5))
    return "#" + "".join(f"{v:02X}" for v in mix)


def contrast(a, b):
    la, lb = sorted((luminance(a), luminance(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


def check_contrast():
    for name, st in SETS.items():
        for bar, ink in BARS[name]:
            fills = {k: ink or st[k] for k in ("ink", "partly", "stopped", "update")}
            fills["dim"] = over(ink or st["ink"], bar, st["dim"])
            for k, c in fills.items():
                assert contrast(c, bar) >= 3, f"{name} {k} {c} on {bar}: {contrast(c, bar):.2f}:1"


def main():
    check_contrast()
    os.makedirs(OUT, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for name, grid_px, px in SHIP:
            st = SETS[name]
            g = GRIDS[(st["grid"], grid_px)]
            tiles = []
            for state, update in COMBOS:
                src, png = (os.path.join(tmp, f"{name}-{grid_px}-{state}-{update}.{e}") for e in ("svg", "png"))
                open(src, "w").write(svg(g, grid_px, st, state, update))
                run("rsvg-convert", "-w", str(grid_px), "-h", str(grid_px), src, "-o", png)
                if not g.get("aa"):  # pixel art: only fully clear, dim and full pixels
                    levels = {int(l.split("#")[1][:2], 16) for l in run("magick", png, "-alpha", "extract", "-depth", "8", "txt:-").splitlines()[1:]}
                    a = st["dim"] * 255
                    assert levels <= {0, 255, int(a), int(a) + 1}, (name, state, update, grid_px, levels)
                if px != grid_px:
                    big = png.replace(".png", "-2x.png")
                    run("magick", png, "-filter", "point", "-resize", "200%", big)
                    # GNOME / KDE scale it back 2:1: that must give the 1x art pixel for pixel.
                    back = png.replace(".png", "-back.png")
                    run("magick", big, "-filter", "box", "-resize", "50%", back)
                    ae = subprocess.run(["magick", "compare", "-metric", "AE", back, png, "null:"], capture_output=True, text=True).stderr.split()[0]
                    assert float(ae) == 0, (name, state, update, "2x doesn't scale back", ae)
                    png = big
                tiles.append(png)
            dst = os.path.join(OUT, f"{name}-{px}.png")
            run("magick", *tiles, "+append", "-define", "png:color-type=6", "-strip", dst)
            print(f"✓ {os.path.relpath(dst, REPO)}")


if __name__ == "__main__":
    sys.exit(main())
