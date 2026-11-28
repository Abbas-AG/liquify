#!/usr/bin/env python3
# Generate a silent local library with tags + embedded covers for Liquify tests.
import os, subprocess, sys, random
from PIL import Image, ImageDraw
out = sys.argv[1]
random.seed(7)
artists = ["Aurora Vale", "Neon Harbor", "The Quiet Kites", "Mira Sol", "Glass Atlas", "Velvet Static"]
for ai, artist in enumerate(artists):
    for alb in range(2):
        album = f"{artist.split()[-1]} Sessions {alb+1}"
        d = os.path.join(out, artist, album)
        os.makedirs(d, exist_ok=True)
        cov = os.path.join(d, "cover.jpg")
        c1 = tuple(random.randrange(30, 230) for _ in range(3)); c2 = tuple(random.randrange(30, 230) for _ in range(3))
        im = Image.new("RGB", (600, 600), c1); dr = ImageDraw.Draw(im)
        for k in range(12):
            dr.ellipse([random.randrange(-200, 290), random.randrange(-200, 290), random.randrange(300, 800), random.randrange(300, 800)], fill=tuple((a*k + b*(12-k))//12 for a, b in zip(c1, c2)))
        im.save(cov, quality=88)
        for t in range(12):
            f = os.path.join(d, f"{t+1:02d} Track {t+1}.mp3")
            if os.path.exists(f): continue
            dur = random.randrange(150, 260)
            subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-t", str(dur), "-i", "anullsrc=r=44100:cl=stereo", "-i", cov,
                            "-map", "0:a", "-map", "1:v", "-c:a", "libmp3lame", "-b:a", "32k", "-c:v", "copy", "-id3v2_version", "3",
                            "-metadata", f"title=Song {chr(65+t)}{ai}{alb} of the {artist.split()[0]}", "-metadata", f"artist={artist}",
                            "-metadata", f"album={album}", "-metadata", f"track={t+1}", "-metadata:s:v", "comment=Cover (front)", f], check=True)
print("ok")
