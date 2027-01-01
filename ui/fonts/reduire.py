"""Réduit la police d'emojis de Google pour RCSTalk : mêmes dessins, en images de 45 x 42 pixels
et 32 couleurs au lieu de 136 x 128 (assez pour les réactions, 16 px, sur un écran réglé à 225 %).

Source : https://github.com/googlefonts/noto-emoji, 2D/fonts/NotoColorEmoji.ttf (licence SIL OFL 1.1).
Demande Python, fonttools, Pillow et pngquant.

    python reduire.py NotoColorEmoji.ttf NotoColorEmoji-42.ttf
"""
import concurrent.futures
import io
import subprocess
import sys

from fontTools.ttLib import TTFont
from PIL import Image

# 109 pixels par cadratin dans la source ; 136 x 128 devient 45 x 42.
PPEM = 36
WIDTH, HEIGHT = 45, 42


def reduced(n):
    return round(n * PPEM / 109)


def smaller(png):
    img = Image.open(io.BytesIO(png)).convert("RGBA").convert("RGBa").resize((WIDTH, HEIGHT), Image.LANCZOS).convert("RGBA")
    raw = io.BytesIO()
    img.save(raw, "PNG")
    cmd = ["pngquant", "--speed", "1", "--strip", "32", "-"]
    return subprocess.run(cmd, input=raw.getvalue(), capture_output=True, check=True).stdout


def main(source, target):
    font = TTFont(source, recalcTimestamp=False)
    (glyphs,) = font["CBDT"].strikeData
    with concurrent.futures.ThreadPoolExecutor() as pool:
        for glyph, png in zip(glyphs.values(), pool.map(lambda g: smaller(g.imageData), list(glyphs.values()))):
            glyph.imageData = png
            m = glyph.metrics
            m.width, m.height = WIDTH, HEIGHT
            m.BearingX, m.BearingY, m.Advance = reduced(m.BearingX), reduced(m.BearingY), reduced(m.Advance)
    (strike,) = font["CBLC"].strikes
    size = strike.bitmapSizeTable
    size.ppemX = size.ppemY = PPEM
    for line in (size.hori, size.vert):
        line.ascender, line.descender, line.widthMax = reduced(line.ascender), reduced(line.descender), reduced(line.widthMax)
    # Nom à part : la police complète est souvent installée aussi.
    for name in font["name"].names:
        if name.nameID in (1, 3, 4):
            name.string = "RCSTalk Noto Emoji"
        elif name.nameID == 6:
            name.string = "RCSTalkNotoEmoji"
    font.save(target)


main(*sys.argv[1:])
