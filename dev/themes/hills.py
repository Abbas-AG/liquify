"""Rolling Hills' wallpaper: a green hill under a summer sky, painted from noise (nobody's
photograph). `python3 dev/themes/hills.py ui/tex` writes hills-day.jpg and hills-night.jpg."""
import subprocess, sys
import numpy as np

W, H = 2560, 1440
rng = np.random.default_rng(2001)

def smooth(a, b, x):
    t = np.clip((x - a) / (b - a), 0, 1)
    return t * t * (3 - 2 * t)

def noise(u, v, seed):
    """Value noise at any coordinates."""
    g = np.random.default_rng(seed).random((256, 256)).astype(np.float32)
    i, j = np.floor(u).astype(int), np.floor(v).astype(int)
    fu, fv = u - i, v - j
    fu, fv = fu * fu * (3 - 2 * fu), fv * fv * (3 - 2 * fv)
    p = lambda a, b: g[b & 255, a & 255]
    return (p(i, j) * (1 - fu) + p(i + 1, j) * fu) * (1 - fv) + (p(i, j + 1) * (1 - fu) + p(i + 1, j + 1) * fu) * fv

def fbm(u, v, seed, octaves=6, gain=0.5):
    s, a, t = 0, 1, 0
    for o in range(octaves):
        s, t = s + a * noise(u * 2**o + 17.3 * o, v * 2**o + 9.1 * o, seed + o), t + a
        a *= gain
    return s / t

mix = lambda a, b, t: a + (b - a) * t[..., None]
c = lambda *rgb: np.array(rgb, np.float32) / 255
x, y = np.meshgrid(np.arange(W, dtype=np.float32) / W, np.arange(H, dtype=np.float32) / H)

# the land's outlines (y of the skyline at each x)
wob = lambda f, s, a: (fbm(x[:1] * f, x[:1] * 0 + s, 300 + s, 5) - 0.5) * a
far = 0.625 + wob(7, 3, 0.05)                                        # blue ridges
back = 0.655 - 0.055 * np.exp(-((x[:1] - 0.12) / 0.20) ** 2) + wob(3, 5, 0.012)
front = 0.80 - 0.245 * smooth(0.02, 0.80, x[:1]) + 0.05 * smooth(0.78, 1.15, x[:1]) + wob(2.2, 7, 0.012)

# sky
t = np.clip(y / 0.66, 0, 1)
sky = mix(np.broadcast_to(c(33, 84, 186), (H, W, 3)), c(92, 146, 226), smooth(0, 0.62, t))
sky = mix(sky, c(182, 211, 243), smooth(0.5, 1.02, t))
# clouds lie on a ceiling: nearer the skyline they're smaller and flatter
d = 1 / np.maximum(0.74 - y, 0.05)
u, v = (x - 0.42) * d * 1.5, d * 1.25
warp = fbm(u * 1.3, v * 1.3, 40, 4) - 0.5
puff = fbm(u * 1.15 + warp * 1.3 + 5, v * 1.5 + warp * 0.9, 11, 8, 0.55)
wisp = fbm(u * 0.8 + warp * 2.6 + 30, v * 3.4 + warp + 3, 77, 7, 0.6)
where = fbm(u * 0.42 + 2, v * 0.5 + 8, 90, 3)
body = smooth(0.50, 0.70, puff + (where - 0.5) * 0.75) * smooth(0.02, 0.2, y)
veil = smooth(0.52, 0.85, wisp + (where - 0.45) * 0.5) * 0.5
lit = np.clip(0.93 + (puff - np.roll(puff, (14, 10), (0, 1))) * 1.6, 0.80, 1.0)
cloud = np.clip(body * 0.95 + veil * (1 - body), 0, 1) * (1 - smooth(0.60, 0.70, y) * 0.4)
img = sky * (1 - cloud[..., None]) + (c(250, 252, 255) * lit[..., None] + c(0, 4, 14) * (1 - lit)[..., None] * 3) * cloud[..., None]

def ground(line, seed, near, tones):
    """Grass from its skyline down: fine and flat far off, coarse near, with cloud shadows."""
    depth = np.clip((y - line) / (1 - line), 0, 1)
    z = 1 / (depth * near + 0.055)
    gu, gv = (x - 0.5) * z * 5, z * 4
    shade = fbm(gu * 0.30 + seed, gv * 0.42, seed, 4)
    patch = fbm(gu * 1.7, gv * 2.3 + seed, seed + 20, 5)
    blade = fbm(x * W / 5, y * H / 11, seed + 40, 3, 0.7) * smooth(0, 0.5, depth) + 0.5 * (1 - smooth(0, 0.5, depth))
    fine = rng.random((H, W), np.float32)
    light = 0.60 * smooth(0.36, 0.60, shade) + 0.40 * patch
    # the sun comes over the shoulder: the crest is brightest
    light = np.clip(light + 0.30 * np.exp(-depth * 7) - 0.16 * smooth(0.35, 1, depth), 0, 1)
    g = mix(np.broadcast_to(tones[0], (H, W, 3)), tones[1], smooth(0, 0.55, light))
    g = mix(g, tones[2], smooth(0.5, 1, light))
    return g * (1 + (blade - 0.5) * 0.34 + (fine - 0.5) * 0.07 * (0.3 + depth))[..., None]

def over(img, layer, line):
    edge = np.clip((y - line) * H / 1.6 + 0.5, 0, 1)
    return mix(img, layer, edge)

img = over(img, mix(np.broadcast_to(c(116, 150, 196), (H, W, 3)), c(150, 180, 206), smooth(0.60, 0.68, y)), far)
b = ground(back, 60, 0.9, [c(70, 116, 48), c(112, 156, 62), c(150, 186, 84)])
img = over(img, mix(b, c(140, 172, 190), np.full((H, W), 0.20, np.float32)), back)
img = over(img, ground(front, 33, 1.5, [c(44, 98, 20), c(92, 152, 32), c(150, 198, 58)]), front)

land = np.clip((y - np.minimum(np.minimum(far, back), front)) * H / 1.6 + 0.5, 0, 1)
day = np.clip(img, 0, 1)
# the same place by moonlight
grey = day @ np.array([0.30, 0.59, 0.11], np.float32)
night = mix(np.broadcast_to(c(4, 8, 26), (H, W, 3)), c(120, 146, 196), np.clip(grey * 0.62 - 0.10, 0, 1)) * 0.86
night = night * (1 - land[..., None]) + (day * c(48, 92, 110) * 1.05) * land[..., None]
stars = (rng.random((H, W)) > 0.99985) & (cloud < 0.15) & (y < 0.55)
for dy, dx, k in [(0, 0, 1), (0, 1, 0.5), (1, 0, 0.5), (1, 1, 0.3)]:
    s = np.roll(stars, (dy, dx), (0, 1)) * (0.4 + 0.6 * x) * k * (1 - land)
    night = night + s[..., None] * 0.8

for name, im, q in [("day", day, 86), ("night", night, 84)]:
    raw = (np.clip(im, 0, 1) * 255 + rng.random((H, W, 1)) * 0.99).astype(np.uint8).tobytes()
    subprocess.run(["magick", "-size", f"{W}x{H}", "-depth", "8", "rgb:-", "-sampling-factor", "4:2:0", "-quality", str(q), f"{sys.argv[1]}/hills-{name}.jpg"], input=raw, check=True)
