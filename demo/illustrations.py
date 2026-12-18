"""Illustrations fictives du mode démonstration (aucune photo réelle) : python illustrations.py"""
import math, random
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

HERE = Path(__file__).parent

def grad(d, w, h, top, bottom, y0=0, y1=None):
    y1 = h if y1 is None else y1
    for y in range(y0, y1):
        t = (y - y0) / max(1, y1 - y0 - 1)
        d.line([(0, y), (w, y)], fill=tuple(int(a + (b - a) * t) for a, b in zip(top, bottom)))

def ridge(w, base, amp, seed, rough=6):
    r = random.Random(seed)
    phases = [r.random() * 6.28 for _ in range(rough)]
    pts = []
    for x in range(0, w + 8, 8):
        y = base
        for k, p in enumerate(phases, 1):
            y -= amp / k * (0.5 + 0.5 * math.sin(x / w * math.pi * k * 1.3 + p))
        pts.append((x, y))
    return pts

def lake():
    w, h = 1200, 900
    im = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(im)
    horizon = 560
    grad(d, w, h, (255, 196, 140), (255, 236, 205), 0, horizon)
    # Soleil
    glow = Image.new("L", (w, h), 0)
    ImageDraw.Draw(glow).ellipse((820, 90, 980, 250), fill=255)
    glow = glow.filter(ImageFilter.GaussianBlur(40))
    im.paste((255, 250, 230), mask=glow)
    d.ellipse((855, 125, 945, 215), fill=(255, 250, 235))
    layers = [((170, 140, 175), 420, 260, 3), ((120, 100, 150), 480, 220, 7), ((70, 70, 115), 540, 160, 11)]
    for col, base, amp, seed in layers:
        pts = ridge(w, base, amp, seed)
        d.polygon(pts + [(w, horizon), (0, horizon)], fill=col)
    # Lac et reflet
    grad(d, w, h, (120, 120, 160), (40, 60, 100), horizon, h)
    refl = im.crop((0, horizon - 340, w, horizon)).transpose(Image.FLIP_TOP_BOTTOM)
    refl = refl.filter(ImageFilter.GaussianBlur(3))
    im.paste(Image.blend(refl, Image.new("RGB", refl.size, (40, 60, 100)), 0.45), (0, horizon))
    d = ImageDraw.Draw(im)
    r = random.Random(4)
    for _ in range(70):
        y = r.randint(horizon + 10, h)
        x = r.randint(0, w)
        d.line([(x, y), (x + r.randint(20, 90), y)], fill=(255, 230, 200), width=1)
    # Sapins au premier plan
    for x0, s in [(40, 1.3), (120, 1.0), (190, 1.5), (1010, 1.2), (1090, 1.6), (1160, 1.1)]:
        base = h - 40
        for k in range(5):
            top = base - (k + 1) * 55 * s
            half = (5 - k) * 22 * s
            d.polygon([(x0, top - 40 * s), (x0 - half, base - k * 55 * s), (x0 + half, base - k * 55 * s)], fill=(25, 45, 50))
    d.rectangle((0, h - 45, w, h), fill=(25, 45, 50))
    im.save(HERE / "lake.jpg", quality=90)

def gym():
    w, h = 1200, 900
    im = Image.new("RGB", (w, h), (238, 232, 222))
    d = ImageDraw.Draw(im)
    grad(d, w, h, (250, 246, 238), (222, 214, 200))
    # Panneaux du mur
    for i, x in enumerate(range(0, w, 150)):
        d.polygon([(x, 0), (x + 150, 0), (x + 150 + (i % 2) * 20, h), (x + (i % 2) * 20, h)],
                  outline=(205, 196, 182), width=3)
    r = random.Random(9)
    colours = [(140, 90, 200), (240, 170, 40), (40, 160, 140), (230, 80, 90), (60, 120, 220)]
    for _ in range(95):
        c = r.choice(colours)
        x, y = r.randint(30, w - 30), r.randint(30, h - 120)
        size = r.randint(16, 42)
        n = r.randint(5, 8)
        rot = r.random() * 6.28
        pts = [(x + math.cos(rot + k * 6.28 / n) * size * r.uniform(0.6, 1.2),
                y + math.sin(rot + k * 6.28 / n) * size * r.uniform(0.6, 1.0)) for k in range(n)]
        d.polygon([(px + 4, py + 6) for px, py in pts], fill=(200, 190, 175))
        d.polygon(pts, fill=c)
        d.ellipse((x - 5, y - 5, x + 5, y + 5), fill=(60, 60, 60))
    # Tapis
    d.rectangle((0, h - 70, w, h), fill=(50, 60, 80))
    im.save(HERE / "gym.jpg", quality=90)

lake()
gym()
