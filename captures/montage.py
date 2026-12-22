"""Montages des captures pour GitHub.

1. rcstalk --demo --shots captures/brut/light        (SLINT_SCALE_FACTOR=2)
2. rcstalk --demo --dark --shots captures/brut/dark
3. brut/light/selection.png : conversation d'Emma, « The view from the top » sélectionné à la souris
   (--shots ne sait pas sélectionner ; capture de la fenêtre de --demo par PrintWindow)
4. python captures/montage.py
"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = Path(__file__).parent
RAW = HERE / "brut"
S = 2  # échelle des captures

FONT = "C:/Windows/Fonts/segoeui.ttf"
FONT_SB = "C:/Windows/Fonts/seguisb.ttf"
GLYPHS = "C:/Windows/Fonts/segmdl2.ttf"

ICON = Image.open(HERE / "app.ico")
ICON.size = max(ICON.info.get("sizes", [ICON.size]))
ICON = ICON.convert("RGBA")

THEMES = {
    "light": dict(bar=(243, 243, 243), text=(26, 26, 26), border=(200, 200, 200)),
    "dark": dict(bar=(32, 32, 32), text=(240, 240, 240), border=(70, 70, 70)),
}


def font(path, px):
    return ImageFont.truetype(path, px)


def window(theme, name, title=None, buttons=True, height=None):
    """Capture dans un cadre façon Windows 11 : barre de titre, coins arrondis.
    `height` : fenêtre moins haute, coupée en bas (barre de titre comprise)."""
    shot = Image.open(RAW / theme / f"{name}.png").convert("RGBA")
    t = THEMES[theme]
    bar = 32 * S if title is not None else 0
    w, h = shot.size
    im = Image.new("RGBA", (w, h + bar), t["bar"])
    im.paste(shot, (0, bar))
    d = ImageDraw.Draw(im)
    if title is not None:
        icon = ICON.resize((16 * S, 16 * S), Image.LANCZOS)
        im.alpha_composite(icon, (10 * S, (bar - icon.height) // 2))
        f = font(FONT, 12 * S)
        room = w - 34 * S - (3 * 46 + 8) * S if buttons else w - 44 * S
        shown = title
        while f.getlength(shown) > room and len(shown) > 1:
            shown = shown[:-2].rstrip() + "…"
        d.text((34 * S, bar // 2), shown, font=f, fill=t["text"], anchor="lm")
        if buttons:
            g = font(GLYPHS, 10 * S)
            for i, ch in enumerate(["\ue8bb", "\ue922", "\ue921"]):
                d.text((w - (23 + i * 46) * S, bar // 2), ch, font=g, fill=t["text"], anchor="mm")
    if height:
        im = im.crop((0, 0, w, height))
    # Coins arrondis et bordure fine
    r = 8 * S
    mask = Image.new("L", im.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, im.width - 1, im.height - 1), r, fill=255)
    im.putalpha(mask)
    ImageDraw.Draw(im).rounded_rectangle((0, 0, im.width - 1, im.height - 1), r, outline=t["border"], width=1)
    return im


def place(canvas, im, x, y):
    """Ombre portée douce puis fenêtre."""
    pad = 60
    sh = Image.new("RGBA", (im.width + 2 * pad, im.height + 2 * pad), (0, 0, 0, 0))
    alpha = im.getchannel("A").point(lambda a: 70 if a else 0)
    sh.paste((0, 0, 0, 255), (pad, pad + 14), alpha)
    sh = sh.filter(ImageFilter.GaussianBlur(26))
    canvas.alpha_composite(sh, (x - pad, y - pad))
    canvas.alpha_composite(im, (x, y))


def menu():
    """Menu du clic droit d'un message. C'est un menu de Windows, absent des captures de Slint :
    redessiné à l'échelle 2 d'après une capture à l'échelle 1 (mêmes entrées, mêmes mesures)."""
    rows = ["Copy", "Copy whole message", None, "Search the web", None, "Forward…"]
    w, h = 253 * S, (6 + sum(26 if r else 11 for r in rows)) * S
    im = Image.new("RGBA", (w, h), (249, 249, 249, 255))
    d = ImageDraw.Draw(im)
    f, y = font(FONT, 15 * S), 3 * S
    for r in rows:
        if r:
            d.text((45 * S, y + 12 * S), r, font=f, fill=(26, 26, 26), anchor="lm")
            y += 26 * S
        else:
            d.line((11 * S, y + 5 * S, w - 11 * S, y + 5 * S), fill=(215, 215, 215), width=S)
            y += 11 * S
    mask = Image.new("L", im.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, w - 1, h - 1), 8 * S, fill=255)
    im.putalpha(mask)
    ImageDraw.Draw(im).rounded_rectangle((0, 0, w - 1, h - 1), 8 * S, outline=(200, 200, 200), width=1)
    return im


def with_alert(canvas, theme, alert, x, y, bottom):
    """« New conversation » raccourcie après un contact entier, et l'alerte dessous, alignée sur
    le bas des grandes fenêtres : rien ne se recouvre."""
    new = window(theme, "new-conversation", "RCSTalk", height=838)
    place(canvas, new, x + (alert.width - new.width) // 2, y)
    place(canvas, alert, x, bottom - alert.height)


def background(w, h, top, bottom):
    bg = Image.new("RGBA", (w, h))
    d = ImageDraw.Draw(bg)
    for y in range(h):
        k = y / (h - 1)
        d.line([(0, y), (w, y)], fill=tuple(int(a + (b - a) * k) for a, b in zip(top, bottom)) + (255,))
    return bg


def hero():
    W, H = 2760, 1654
    c = background(W, H, (236, 241, 248), (214, 224, 239))
    d = ImageDraw.Draw(c)
    big = ICON.resize((112, 112), Image.LANCZOS)
    c.alpha_composite(big, (120, 92))
    d.text((256, 148), "RCSTalk", font=font(FONT_SB, 92), fill=(28, 36, 52), anchor="lm")
    d.text((122, 262), "A native, lightweight portable Windows client for your phone's SMS and RCS, in small windows inspired by Google Talk.",
           font=font(FONT, 38), fill=(70, 82, 104), anchor="lm")
    x, y = 120, 350
    for im in (window("light", "list", "RCSTalk"), window("light", "selection", "RCSTalk"),
               window("dark", "window", "Weekend Climbing Crew")):
        place(c, im, x, y)
        x += im.width + 80
    # Clic droit sur le texte sélectionné ; le menu reste dans la fenêtre.
    place(c, menu(), 120 + 560 + 80 + 20, y + 32 * S + 400)
    with_alert(c, "dark", window("light", "alert"), x, y, H - 120)
    c.convert("RGB").save(HERE / "rcstalk.png", optimize=True)


def gallery(theme):
    left = [window(theme, n, t) for n, t in
            [("list", "RCSTalk"), ("conversation", "RCSTalk"), ("window", "Weekend Climbing Crew")]]
    settings, alert = window(theme, "settings", "RCSTalk"), window(theme, "alert")
    gap, margin = 70, 110
    W = sum(i.width for i in left) + alert.width + settings.width + gap * 4 + 2 * margin
    H = settings.height + 2 * margin
    top, bottom = ((236, 241, 248), (214, 224, 239)) if theme == "light" else ((44, 48, 58), (24, 26, 32))
    c = background(W, H, top, bottom)
    x = margin
    for i in left:
        place(c, i, x, margin)
        x += i.width + gap
    with_alert(c, theme, alert, x, margin, H - margin)
    place(c, settings, x + alert.width + gap, margin)
    c.convert("RGB").save(HERE / f"rcstalk-{theme}.png", optimize=True)


hero()
gallery("light")
gallery("dark")
