#!/usr/bin/env python3
# The icon sets themes choose from, made from ui/icons/*.svg: the same drawings with another
# pen. thin: a hairline; bold: a heavy round stroke; hard: square ends, no smoothing (it
# breaks into pixels at the size it's drawn).
import glob, os, re
D = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../ui/icons")
SKIP = {"snowflake", "instagram"}
for f in sorted(glob.glob(D + "/*.svg")):
    n = os.path.basename(f)
    if n[:-4] in SKIP: continue
    s = open(f).read()
    def width(k): return re.sub(r'stroke-width="([\d.]+)"', lambda m: 'stroke-width="%.4g"' % (float(m[1]) * k), s)
    hard = width(1.1).replace('stroke-linecap="round"', 'stroke-linecap="square"').replace('stroke-linejoin="round"', 'stroke-linejoin="miter"')
    hard = hard.replace("<svg ", '<svg shape-rendering="crispEdges" ', 1)
    for d, t in (("thin", width(.68)), ("bold", width(1.32)), ("hard", hard)):
        os.makedirs(f"{D}/{d}", exist_ok=True)
        open(f"{D}/{d}/{n}", "w").write(t)
