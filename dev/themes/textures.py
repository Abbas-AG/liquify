#!/usr/bin/env python3
# The small tiles the themes' materials are made of (ui/tex). All drawn here from noise and
# geometry; every one repeats without a seam. Black and white tiles carry their strength in
# alpha, so one tile works on any colour.
import math, os
import numpy as np
from PIL import Image
D = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../ui/tex")
R = np.random.default_rng(1974)
def blur(a, sx, sy):  # wraps round, so tiles repeat
    f = np.fft.fft2(a); h, w = a.shape
    fx, fy = np.fft.fftfreq(w), np.fft.fftfreq(h)
    g = np.exp(-2 * (math.pi ** 2) * ((fx[None] * sx) ** 2 + (fy[:, None] * sy) ** 2))
    o = np.fft.ifft2(f * g).real
    return (o - o.mean()) / (o.std() + 1e-9)
def bw(v, name, amax, levels=12):
    # signed value -> white (light) or black (shade) with alpha
    a = np.clip(np.abs(v) * amax, 0, 255)
    a = np.round(a / (255 / levels / 4)) * (255 / levels / 4)
    o = np.zeros(v.shape + (4,), np.uint8); o[..., :3] = np.where(v > 0, 255, 0)[..., None]; o[..., 3] = a
    Image.fromarray(o).quantize(64, method=Image.Quantize.FASTOCTREE).save(f"{D}/{name}.png", optimize=True)
# brushed metal: noise drawn out along x
n = blur(R.normal(size=(128, 256)), 34, .45) + .35 * blur(R.normal(size=(128, 256)), 90, .8)
bw(n, "brushed", 15)
# linen: threads both ways
w = np.zeros((64, 64)); y, x = np.mgrid[:64, :64]
w = .8 * blur(R.normal(size=(64, 64)), 6, .4) * (y % 2 * 2 - 1 + .4) + .8 * blur(R.normal(size=(64, 64)), .4, 6) * (x % 2 * 2 - 1 + .4)
bw(w, "linen", 17)
# leather: cells (distance to the nearest of many points), lit from above
N = 128; P = R.random((150, 2)) * N; yy, xx = np.mgrid[:N, :N]
d = np.stack([np.hypot((xx - p[0] + N / 2) % N - N / 2, (yy - p[1] + N / 2) % N - N / 2) for p in P]); d.sort(0)
h = np.clip((d[1] - d[0]) / 3.2, 0, 1); h = np.fft.ifft2(np.fft.fft2(h) * np.exp(-2 * math.pi ** 2 * .7 * (np.fft.fftfreq(N)[None] ** 2 + np.fft.fftfreq(N)[:, None] ** 2))).real
l = np.roll(h, 1, 0) - np.roll(h, -1, 0); bw(-l * 2.2 - (1 - h) * .5 + .12, "leather", 60)
# pinstripes
p = np.zeros((4, 8)); p[:, ::8] = 0; p[:, 0] = -1; p[:, 4] = .0; bw(p, "pinstripe", 7, 60)
# walnut, along x: rings cut lengthways, pores, warmth
W, H = 512, 160
wob = blur(R.normal(size=(H, W)), 70, 9) * 5 + blur(R.normal(size=(H, W)), 26, 4) * 1.2
Y = np.arange(H)[:, None] + wob
ring = np.sin(Y * 2 * math.pi / 20) * .5 + np.sin(Y * 2 * math.pi / (160 / 23) + 1) * .3
fine = blur(R.normal(size=(H, W)), 40, .5) * .22; pores = np.clip(blur(R.normal(size=(H, W)), 7, .45) - 1.5, 0, 2) * .5
v = np.clip(.5 + ring * .26 + fine * .55 - pores * .45 + blur(R.normal(size=(H, W)), 120, 26) * .06, 0, 1)[..., None]
rgb = np.array([48, 25, 13]) * (1 - v) + np.array([128, 76, 42]) * v
im = Image.fromarray(rgb.astype(np.uint8))
im.quantize(40, dither=0).save(f"{D}/wood.png", optimize=True)
im.crop((0, 0, 512, 32)).rotate(90, expand=True).quantize(32, dither=0).save(f"{D}/wood-up.png", optimize=True)
# Geometry is SVG, so it's drawn sharp at every scale.
def svg(name, w, h, body): open(f"{D}/{name}.svg", "w").write(f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{body}</svg>')
# khatam: eight-point stars whose tips meet, crosses between them, a rosette inside
T = 112; c = T / 2; q = math.cos(math.pi / 4) / math.cos(math.pi / 8)
def star(cx, cy, r, rot=0):
    return "M" + "L".join(f"{cx + (r if i % 2 == 0 else r * q) * math.sin(math.pi * i / 8 + rot):.2f} {cy - (r if i % 2 == 0 else r * q) * math.cos(math.pi * i / 8 + rot):.2f}" for i in range(16)) + "Z"
def pen(d, a, w, f=0): return f'<path d="{d}" fill="#fff" fill-opacity="{f}" stroke="#fff" stroke-opacity="{a}" stroke-width="{w}"/>'
b = pen(star(c, c, c), 1, 1.1, .08) + pen(star(c, c, c * .87), .45, .8) + pen(star(c, c, c * .46, math.pi / 8), .75, .8, .13)
for i in range(8):
    a = math.pi * i / 4 + math.pi / 8
    b += f'<path d="M{c + c * .46 * math.sin(a):.2f} {c - c * .46 * math.cos(a):.2f}L{c + c * .87 * q * math.sin(a):.2f} {c - c * .87 * q * math.cos(a):.2f}" stroke="#fff" stroke-opacity=".45" stroke-width=".8"/>'
for x in (0, T):
    for y in (0, T): b += pen(star(x, y, T * .13), .75, .8) + f'<circle cx="{x}" cy="{y}" r="{T * .035:.1f}" fill="#fff" fill-opacity=".6"/>'
svg("khatam", T, T, b)
# a speaker grille; the dots of a dotted line; the empty cells of a text bar; a tuner's scale
svg("grille", 12, 12, '<circle cx="6" cy="6" r="2.1" fill="#fff"/>')
svg("lamp", 10, 10, '<circle cx="5" cy="5" r="2.5" fill="#fff"/>')
svg("dots", 8, 8, '<circle cx="4" cy="4" r="1.5" fill="#fff"/>')
svg("cells", 10, 12, "".join(f'<rect x="{x}" y="{y}" width="1" height="1" fill="#fff"/>' for y in range(1, 11, 2) for x in range(1 + (y // 2) % 2, 9, 2)))
svg("ticks", 40, 12, "".join(f'<rect x="{x}" y="{0 if x == 0 else 5}" width="1" height="{12 if x == 0 else 7}" fill="#fff" fill-opacity="{1 if x == 0 else .55}"/>' for x in range(0, 40, 8)))
# a stitch; a tablecloth of two crossing stripes
svg("stitch", 14, 2, '<rect x="2" y="0" width="8" height="2" rx="1" fill="#fff"/>')
svg("gingham", 36, 36, '<path d="M0 0H18V36H0Z" fill="#fff" fill-opacity=".5"/><path d="M0 0H36V18H0Z" fill="#fff" fill-opacity=".5"/>')
print({f: os.path.getsize(f"{D}/{f}") for f in sorted(os.listdir(D))}, sum(os.path.getsize(f"{D}/{f}") for f in os.listdir(D)))

# clouds for Rolling Hills: puffs along a flat foot, their edges eaten by noise, lit from above
def cloud(seed, w=320, h=130):
    r = np.random.default_rng(seed); k = 2; W, H = w * k, h * k
    y, x = np.mgrid[0:H, 0:W].astype(float)
    n = sum(blur(r.standard_normal((H, W)), z, z) * a for z, a in ((34, .5), (15, .28), (7, .15), (3, .07)))
    body = np.full((H, W), -9.0)
    for i in range(11):
        t = (i + .5) / 11 + r.uniform(-.03, .03); rad = H * (.12 + .3 * math.sin(math.pi * t) ** 1.2 * r.uniform(.7, 1.1))
        cx, cy = W * (.13 + .74 * t), H * .74 - rad * .62
        body = np.maximum(body, 1 - np.hypot((x - cx) / 1.25, y - cy) / rad)
    foot = np.clip((H * .8 - y) / (H * .16), -1, 1) * .5
    a = np.clip((np.minimum(body, foot) + n * .26 + .1) / .6, 0, 1); a = a * a * (3 - 2 * a)
    edge = np.clip(np.minimum(np.minimum(x, W - x), np.minimum(y, H - y)) / 26, 0, 1); a *= edge
    shade = np.clip((y / H - .36) * 1.2 - n * .3, 0, .8)
    o = np.zeros((H, W, 4)); o[..., 0] = 255 - 88 * shade; o[..., 1] = 255 - 58 * shade; o[..., 2] = 255 - 20 * shade; o[..., 3] = a * 244
    Image.fromarray(o.astype("uint8"), "RGBA").resize((w, h), Image.LANCZOS).quantize(200, method=Image.Quantize.FASTOCTREE).save(f"{D}/cloud-{seed}.png", optimize=True)
cloud(6); cloud(11)
