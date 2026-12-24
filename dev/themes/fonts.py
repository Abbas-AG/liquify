#!/usr/bin/env python3
# The themes' fonts (ui/fonts): Latin subsets of freely licensed fonts, and two faces drawn
# from the public-domain X11 "misc-fixed" 6x10 bitmap: round dots (Dot Matrix) and square
# pixels (Llama's display). Needs fonttools and Pillow. Licences: ui/fonts/LICENSES.md.
import gzip, io, os, sys
from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from PIL import PcfFontFile

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../ui/fonts")
F = "/usr/share/fonts/"
LATIN = list(range(0x20, 0x7f)) + list(range(0xa0, 0x180)) + [0x2013, 0x2014, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2026, 0x2190, 0x2191, 0x2192, 0x2193, 0x2212, 0x20ac, 0x2122, 0x266a]
BOXES = list(range(0x2500, 0x25a0)) + [0x25a0, 0x25b6, 0x25cf]

def cut(src, name, extra=(), family=None):
    o = subset.Options()
    o.layout_features = ["kern", "liga", "mark", "mkmk", "ccmp", "locl", "tnum"]
    o.hinting = False
    o.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14, 16, 17]
    f = subset.load_font(F + src, o)
    s = subset.Subsetter(o); s.populate(unicodes=LATIN + list(extra)); s.subset(f)
    if family:  # its name is reserved for the unmodified font
        for i in (1, 3, 4, 6, 16):
            f["name"].setName(family if i in (1, 16) else name, i, 3, 1, 0x409)
        f["name"].names = [n for n in f["name"].names if n.platformID == 3]
    subset.save_font(f, f"{OUT}/{name}.ttf", o)

def bitmap(name, family, shape):
    pcf = PcfFontFile.PcfFontFile(io.BytesIO(gzip.open(F + "misc/6x10-ISO8859-1.pcf.gz").read()))
    U = 100  # one pixel
    pen = TTGlyphPen(None)
    if shape == "dot":
        r, k = 43, 24  # a circle as an 8-point quadratic
        c = 50
        import math
        n = 8
        pts = [(c + r * math.cos(-i * math.tau / n), c + r * math.sin(-i * math.tau / n)) for i in range(n)]
        ctl = [(c + r / math.cos(math.pi / n) * math.cos(-(i + .5) * math.tau / n), c + r / math.cos(math.pi / n) * math.sin(-(i + .5) * math.tau / n)) for i in range(n)]
        R = lambda p: (round(p[0]), round(p[1]))
        pen.moveTo(R(pts[0]))
        for i in range(n): pen.qCurveTo(R(ctl[i]), R(pts[(i + 1) % n]))
        pen.closePath()
    else:
        a, b = 3, 97
        pen.moveTo((a, a)); pen.lineTo((a, b)); pen.lineTo((b, b)); pen.lineTo((b, a)); pen.closePath()
    glyphs = {".notdef": TTGlyphPen(None).glyph(), "px": pen.glyph()}
    adv = {".notdef": (600, 0), "px": (100, 0)}
    cmap = {}
    for code in range(0x20, 0x100):
        g = pcf.glyph[code]
        if not g: continue
        (dx, dy), (x0, y0, x1, y1), src, im = g[0], g[1], g[2], g[3]
        p = TTGlyphPen({"px": None})
        for y in range(im.size[1]):
            for x in range(im.size[0]):
                if im.getpixel((x, y)):
                    # y1 is the bitmap's lower edge below the baseline
                    p.addComponent("px", (1, 0, 0, 1, (x0 + x) * U, (-(y0 + y) - 1) * U))
        n = f"u{code:04X}"
        glyphs[n] = p.glyph(); adv[n] = (600, 0); cmap[code] = n
    for alias, real in {0x2019: 0x27, 0x2018: 0x27, 0x201c: 0x22, 0x201d: 0x22, 0x2013: 0x2d, 0x2014: 0x2d, 0x2212: 0x2d, 0x2022: 0xb7}.items():
        cmap[alias] = cmap[real]
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(list(glyphs)); fb.setupCharacterMap(cmap); fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics({k: (v[0], glyphs[k].xMin if hasattr(glyphs[k], "xMin") else 0) for k, v in adv.items()})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({"familyName": family, "styleName": "Regular", "copyright": "Drawn from the X11 misc-fixed 6x10 bitmap font (public domain)"})
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200, sxHeight=500, sCapHeight=700)
    fb.setupPost(isFixedPitch=1)
    fb.save(f"{OUT}/{name}.ttf")

for s, n in [("TTF/OpenSans-Regular.ttf", "OpenSans-Regular"), ("TTF/OpenSans-SemiBold.ttf", "OpenSans-SemiBold"),
             ("TTF/DejaVuSansCondensed.ttf", "DejaVuSansCondensed"), ("TTF/DejaVuSansCondensed-Bold.ttf", "DejaVuSansCondensed-Bold"),
             ("noto/NotoSerif-Regular.ttf", "NotoSerif-Regular"), ("noto/NotoSerif-Bold.ttf", "NotoSerif-Bold")]:
    cut(s, n)
for w in ("Regular", "Bold"):
    cut(f"liberation/LiberationSans-{w}.ttf", f"LiquifyGrotesk-{w}", family="Liquify Grotesk")
from fontTools.varLib import instancer
# Fredoka isn't packaged here: github.com/google/fonts, ofl/fredoka, its variable font as argument 1.
for wght, style in ((420, "Regular"), (600, "Bold")):
    f = instancer.instantiateVariableFont(TTFont(sys.argv[1]), {"wght": wght, "wdth": 100})
    o = subset.Options(); o.layout_features = ["kern", "ccmp", "mark"]; o.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14]; o.hinting = False
    s = subset.Subsetter(o); s.populate(unicodes=LATIN); s.subset(f)
    f["OS/2"].usWeightClass = 400 if style == "Regular" else 700
    f["name"].setName("Fredoka", 1, 3, 1, 0x409); f["name"].setName(style, 2, 3, 1, 0x409)
    f["name"].setName(f"Fredoka-{style}", 6, 3, 1, 0x409); f["name"].setName(f"Fredoka {style}", 4, 3, 1, 0x409)
    f.save(f"{OUT}/Fredoka-{style}.ttf")
for wght, style in ((400, "Regular"), (700, "Bold")):
    f = instancer.instantiateVariableFont(TTFont(F + "cantarell/Cantarell-VF.otf"), {"wght": wght})
    o = subset.Options(); o.layout_features = ["kern", "ccmp"]; o.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14]
    s = subset.Subsetter(o); s.populate(unicodes=LATIN); s.subset(f)
    f["OS/2"].usWeightClass = wght
    f["name"].setName("Cantarell", 1, 3, 1, 0x409); f["name"].setName(style, 2, 3, 1, 0x409)
    f["name"].setName(f"Cantarell-{style}", 6, 3, 1, 0x409); f["name"].setName(f"Cantarell {style}", 4, 3, 1, 0x409)
    f.save(f"{OUT}/Cantarell-{style}.otf")
for w in ("Regular", "Bold"):
    cut(f"Adwaita/AdwaitaMono-{w}.ttf", f"AdwaitaMono-{w}", BOXES)
bitmap("LiquifyDots", "Liquify Dots", "dot")
bitmap("LiquifyPixels", "Liquify Pixels", "square")
