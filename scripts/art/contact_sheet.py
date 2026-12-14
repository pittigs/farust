#!/usr/bin/env python3
"""Art contact sheet (Phase 185): per unit a close view, play zoom (25 m, 1080p crop x2) on light and
dark ground with two armies, and two animation frames. usage: sheet185.py OUT.png TITLE UNIT..."""
import os, subprocess, sys, tempfile
from PIL import Image, ImageDraw, ImageFont
W = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
F = W + "/target/release/farust"
PKG = W + "/content/farust-content"
env = dict(os.environ, FA_PATH="/nonexistent")
tmp = tempfile.mkdtemp(prefix="s185", dir=os.environ.get("S185TMP", "/tmp"))
TW, TH = 320, 240

def bounds(u):
    import re
    t = open(f"{PKG}/factions/{u.split('_')[0]}/units/{u}.bp").read()
    m = re.search(r"SizeX = ([\d.]+), SizeY = ([\d.]+), SizeZ = ([\d.]+)", t)
    return [float(x) for x in m.groups()]

def view(u, out, *args):
    subprocess.run([F, "asset", "view", PKG, u, *args, "--snapshot", out], env=env, check=True, capture_output=True)
    return Image.open(out).convert("RGB")

def clips(u):
    t = open(f"{PKG}/factions/{u.split('_')[0]}/units/{u}.bp").read()
    import re
    return re.findall(r"Name = '([a-z_.0-9]+)', File", t)

try:
    font = ImageFont.truetype("/usr/share/fonts/TTF/DejaVuSans.ttf", 13)
    bfont = ImageFont.truetype("/usr/share/fonts/TTF/DejaVuSans.ttf", 18)
except Exception:
    font = bfont = ImageFont.load_default()

def label(im, text):
    d = ImageDraw.Draw(im)
    w = d.textlength(text, font=font)
    d.rectangle([0, 0, w + 8, 17], fill=(20, 22, 20))
    d.text((4, 1), text, fill=(235, 235, 225), font=font)
    return im

def play_dist(span):
    # 25 m (the start-of-match zoom) for everything up to T3 size; experimentals pull back.
    return max(25.0, span * 7.0)

def play(u, ground, span):
    args = ["--distance", "%.0f" % play_dist(span), "--size", "1920x1080", "--armies", "#3070E6,#E02C26", "--spacing", "%.2f" % max(1.6, span * 1.3)]
    if ground:
        args += ["--ground", ground]
    im = view(u, f"{tmp}/{u}_play_{ground}.png", *args)
    cx, cy = 960, 540
    cw, ch = TW // 2, TH // 2
    return im.crop((cx - cw, cy - ch, cx + cw, cy + ch)).resize((TW, TH), Image.NEAREST)

def row(u):
    sx, sy, sz = bounds(u)
    span = max(sx, sy, sz)
    dist = max(2.0, span * 2.4)
    tiles = [label(view(u, f"{tmp}/{u}_close.png", "--distance", "%.2f" % dist, "--size", f"{TW}x{TH}", "--anim", "none"), "close")]
    tiles.append(label(play(u, None, span), "play %.0f m, light" % play_dist(span)))
    tiles.append(label(play(u, "#040504", span), "play %.0f m, dark" % play_dist(span)))
    cl = clips(u)
    a = "move" if "move" in cl else ("build" if "build" in cl else "idle")
    tiles.append(label(view(u, f"{tmp}/{u}_a1.png", "--distance", "%.2f" % dist, "--size", f"{TW}x{TH}", "--anim", a, "--anim-time", "0.2", "--yaw", "1.2"), f"{a} t=0.2 (side)"))
    b = "fire" if "fire" in cl else ("death" if "death" in cl else "idle")
    extra = ["--aim", "30,10", "--shot", "0.08"] if b == "fire" else []
    tiles.append(label(view(u, f"{tmp}/{u}_a2.png", "--distance", "%.2f" % dist, "--size", f"{TW}x{TH}", "--anim", b, "--anim-time", "0.1" if b == "fire" else "1.0", *extra), f"{b}" + (" + aim/recoil" if b == "fire" else " t=1.0")))
    r = Image.new("RGB", (TW * len(tiles), TH + 22), (24, 26, 24))
    d = ImageDraw.Draw(r)
    d.text((6, 2), u, fill=(240, 240, 230), font=bfont)
    for i, t in enumerate(tiles):
        r.paste(t, (i * TW, 22))
    return r

out, title, units = sys.argv[1], sys.argv[2], sys.argv[3:]
rows = [row(u) for u in units]
sheet = Image.new("RGB", (rows[0].width, 30 + sum(r.height for r in rows)), (24, 26, 24))
ImageDraw.Draw(sheet).text((8, 5), title, fill=(255, 255, 240), font=bfont)
y = 30
for r in rows:
    sheet.paste(r, (0, y)); y += r.height
sheet.save(out, optimize=True)
print(out, sheet.size)
