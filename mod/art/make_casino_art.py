"""Draws the casino mod's pictures (slot symbols, button icons, header) and writes
them as raw sprites for the DLL: victory-menu/assets/casino/<name>.bin =
u32 width, u32 height (little-endian), then straight RGBA rows.
Also writes a contact sheet, art/preview.png, to look at.

Everything is drawn here from shapes and the system's fonts (no outside art).
Run: python -I art/make_casino_art.py   (from the mod folder)
"""
import os
import struct
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "victory-menu", "assets", "casino")
FONTS = "C:/Windows/Fonts/"
SS = 4  # supersampling


def font(name, px):
    return ImageFont.truetype(FONTS + name, px)


def canvas(w, h):
    return Image.new("RGBA", (w * SS, h * SS), (0, 0, 0, 0))


def finish(img, w, h):
    return img.resize((w, h), Image.LANCZOS)


def radial(size, centre, radius, inner, outer):
    """An RGBA radial gradient (inner colour at centre to outer at radius)."""
    w, h = size
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    d = np.sqrt((x - centre[0]) ** 2 + (y - centre[1]) ** 2) / radius
    t = np.clip(d, 0, 1)[..., None]
    a = np.array(inner, np.float32)
    b = np.array(outer, np.float32)
    return Image.fromarray((a * (1 - t) + b * t).astype(np.uint8), "RGBA")


def vertical(size, top, bottom):
    w, h = size
    t = np.linspace(0, 1, h, dtype=np.float32)[:, None, None]
    a = np.array(top, np.float32)
    b = np.array(bottom, np.float32)
    arr = np.broadcast_to(a * (1 - t) + b * t, (h, w, 4)).astype(np.uint8)
    return Image.fromarray(arr, "RGBA")


def paste_masked(dst, src, mask):
    """Lays `src` over `dst` where `mask` (L) is set."""
    layer = Image.new("RGBA", dst.size, (0, 0, 0, 0))
    layer.paste(src, (0, 0), mask)
    dst.alpha_composite(layer)


def shadow(img, offset, blur, alpha=150):
    """A soft drop shadow of `img`'s shape, under it."""
    a = img.split()[3]
    sh = Image.new("RGBA", img.size, (0, 0, 0, 0))
    sh.putalpha(a.point(lambda v: v * alpha // 255))
    sh = sh.filter(ImageFilter.GaussianBlur(blur))
    out = Image.new("RGBA", img.size, (0, 0, 0, 0))
    out.alpha_composite(sh, offset)
    out.alpha_composite(img)
    return out


def glossy_disc(img, box, base_in, base_out, rim):
    """A shaded sphere-like disc inside `box`."""
    x0, y0, x1, y1 = box
    w, h = img.size
    mask = Image.new("L", img.size, 0)
    ImageDraw.Draw(mask).ellipse(box, fill=255)
    cx, cy = x0 + (x1 - x0) * 0.38, y0 + (y1 - y0) * 0.35
    grad = radial((w, h), (cx, cy), (x1 - x0) * 0.75, base_in, base_out)
    paste_masked(img, grad, mask)
    d = ImageDraw.Draw(img)
    d.ellipse(box, outline=rim, width=int((x1 - x0) * 0.045))
    # Specular highlight.
    hl = Image.new("RGBA", img.size, (0, 0, 0, 0))
    hw = (x1 - x0)
    ImageDraw.Draw(hl).ellipse((x0 + hw * 0.2, y0 + hw * 0.12, x0 + hw * 0.5, y0 + hw * 0.36), fill=(255, 255, 255, 170))
    hl = hl.filter(ImageFilter.GaussianBlur(hw * 0.04))
    img.alpha_composite(hl)


def cherry(n=256):
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    stem = (46, 125, 50, 255)
    # Stems from the top joint to each cherry.
    top = (s * 0.62, s * 0.12)
    for end in ((s * 0.33, s * 0.55), (s * 0.68, s * 0.6)):
        pts = []
        for i in range(21):
            t = i / 20
            # A quadratic curve bowing outward.
            cx, cy = (top[0] + end[0]) / 2 - s * 0.08, (top[1] + end[1]) / 2 - s * 0.05
            x = (1 - t) ** 2 * top[0] + 2 * (1 - t) * t * cx + t ** 2 * end[0]
            y = (1 - t) ** 2 * top[1] + 2 * (1 - t) * t * cy + t ** 2 * end[1]
            pts.append((x, y))
        d.line(pts, fill=(30, 80, 34, 255), width=int(s * 0.05), joint="curve")
        d.line(pts, fill=stem, width=int(s * 0.03), joint="curve")
    # Leaf.
    leaf = [(s * 0.62, s * 0.13), (s * 0.78, s * 0.05), (s * 0.93, s * 0.12), (s * 0.80, s * 0.2)]
    d.polygon(leaf, fill=(76, 175, 80, 255), outline=(27, 94, 32, 255), width=int(s * 0.012))
    d.line([(s * 0.63, s * 0.13), (s * 0.9, s * 0.12)], fill=(27, 94, 32, 255), width=int(s * 0.01))
    glossy_disc(img, (s * 0.10, s * 0.48, s * 0.52, s * 0.90), (255, 90, 90, 255), (150, 0, 20, 255), (90, 0, 10, 255))
    glossy_disc(img, (s * 0.46, s * 0.53, s * 0.88, s * 0.95), (255, 90, 90, 255), (150, 0, 20, 255), (90, 0, 10, 255))
    return shadow(finish(img, n, n), (4, 6), 5)


def lemon(n=256):
    img = canvas(n, n)
    s = n * SS
    mask = Image.new("L", img.size, 0)
    md = ImageDraw.Draw(mask)
    md.ellipse((s * 0.12, s * 0.22, s * 0.88, s * 0.82), fill=255)
    md.polygon([(s * 0.05, s * 0.52), (s * 0.2, s * 0.40), (s * 0.2, s * 0.64)], fill=255)
    md.polygon([(s * 0.95, s * 0.52), (s * 0.8, s * 0.40), (s * 0.8, s * 0.64)], fill=255)
    mask = mask.filter(ImageFilter.GaussianBlur(s * 0.006))
    grad = radial(img.size, (s * 0.4, s * 0.38), s * 0.55, (255, 245, 140, 255), (225, 170, 0, 255))
    paste_masked(img, grad, mask)
    # Rim.
    edge = mask.filter(ImageFilter.FIND_EDGES).filter(ImageFilter.MaxFilter(int(s * 0.012) | 1))
    rim = Image.new("RGBA", img.size, (150, 100, 0, 255))
    paste_masked(img, rim, edge)
    # Pores and highlight.
    hl = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(hl).ellipse((s * 0.28, s * 0.3, s * 0.55, s * 0.42), fill=(255, 255, 255, 160))
    img.alpha_composite(hl.filter(ImageFilter.GaussianBlur(s * 0.03)))
    d = ImageDraw.Draw(img)
    d.polygon([(s * 0.5, s * 0.24), (s * 0.66, s * 0.08), (s * 0.78, s * 0.16), (s * 0.6, s * 0.27)],
              fill=(76, 175, 80, 255), outline=(27, 94, 32, 255), width=int(s * 0.01))
    return shadow(finish(img, n, n), (4, 6), 5)


def bell(n=256):
    img = canvas(n, n)
    s = n * SS
    # The bell's outline: a dome flaring to a lip.
    pts = []
    for i in range(41):
        t = i / 40
        y = s * (0.14 + 0.62 * t)
        half = s * (0.11 + 0.20 * t ** 1.6 + 0.12 * max(0, t - 0.75) * 4)
        pts.append((s / 2 - half, y))
    right = [(s - x, y) for x, y in reversed(pts)]
    shape = pts + [(s * 0.13, s * 0.80), (s * 0.87, s * 0.80)] + right
    mask = Image.new("L", img.size, 0)
    md = ImageDraw.Draw(mask)
    md.polygon(shape, fill=255)
    md.ellipse((s * 0.38, s * 0.08, s * 0.62, s * 0.30), fill=255)
    grad = radial(img.size, (s * 0.38, s * 0.35), s * 0.6, (255, 236, 150, 255), (190, 120, 10, 255))
    paste_masked(img, grad, mask)
    edge = mask.filter(ImageFilter.FIND_EDGES).filter(ImageFilter.MaxFilter(int(s * 0.012) | 1))
    paste_masked(img, Image.new("RGBA", img.size, (110, 65, 0, 255)), edge)
    d = ImageDraw.Draw(img)
    # Lip band and clapper.
    d.rounded_rectangle((s * 0.12, s * 0.74, s * 0.88, s * 0.82), radius=s * 0.03, fill=(220, 160, 30, 255), outline=(110, 65, 0, 255), width=int(s * 0.01))
    glossy_disc(img, (s * 0.42, s * 0.78, s * 0.58, s * 0.94), (255, 230, 150, 255), (170, 110, 10, 255), (110, 65, 0, 255))
    # Top loop.
    d.ellipse((s * 0.44, s * 0.03, s * 0.56, s * 0.13), outline=(150, 95, 0, 255), width=int(s * 0.025))
    hl = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(hl).ellipse((s * 0.34, s * 0.28, s * 0.43, s * 0.56), fill=(255, 255, 255, 90))
    img.alpha_composite(hl.filter(ImageFilter.GaussianBlur(s * 0.025)))
    return shadow(finish(img, n, n), (4, 6), 5)


def bar(n=256):
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    box = (s * 0.06, s * 0.30, s * 0.94, s * 0.72)
    d.rounded_rectangle(box, radius=s * 0.07, fill=(250, 200, 60, 255))
    inner = (s * 0.09, s * 0.33, s * 0.91, s * 0.69)
    m = Image.new("L", img.size, 0)
    ImageDraw.Draw(m).rounded_rectangle(inner, radius=s * 0.055, fill=255)
    paste_masked(img, vertical(img.size, (60, 60, 70, 255), (5, 5, 10, 255)), m)
    f = font("ariblk.ttf", int(s * 0.27))
    tw = d.textlength("BAR", font=f)
    tx, ty = s / 2 - tw / 2, s * 0.335
    txt = Image.new("RGBA", img.size, (0, 0, 0, 0))
    td = ImageDraw.Draw(txt)
    td.text((tx, ty), "BAR", font=f, fill=(255, 255, 255, 255), stroke_width=int(s * 0.012), stroke_fill=(200, 150, 20, 255))
    img.alpha_composite(txt)
    gl = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(gl).rounded_rectangle((s * 0.1, s * 0.335, s * 0.9, s * 0.46), radius=s * 0.05, fill=(255, 255, 255, 50))
    img.alpha_composite(gl)
    return shadow(finish(img, n, n), (4, 6), 5)


def seven(n=256):
    img = canvas(n, n)
    s = n * SS
    f = font("impact.ttf", int(s * 0.92))
    d = ImageDraw.Draw(img)
    bbox = d.textbbox((0, 0), "7", font=f)
    tx = s / 2 - (bbox[2] + bbox[0]) / 2
    ty = s / 2 - (bbox[3] + bbox[1]) / 2
    # Gold outline, then a red gradient body.
    d.text((tx, ty), "7", font=f, fill=(0, 0, 0, 0), stroke_width=int(s * 0.04), stroke_fill=(255, 200, 50, 255))
    m = Image.new("L", img.size, 0)
    ImageDraw.Draw(m).text((tx, ty), "7", font=f, fill=255)
    paste_masked(img, vertical(img.size, (255, 80, 80, 255), (170, 0, 20, 255)), m)
    ramp = np.clip(1 - np.linspace(0, 1, s, dtype=np.float32) / 0.5, 0, 1) * 95
    hl = np.broadcast_to(ramp[:, None], (s, s)).astype(np.uint8)
    hl = Image.fromarray(np.minimum(hl, np.array(m)), "L")
    paste_masked(img, Image.new("RGBA", img.size, (255, 255, 255, 255)), hl)
    return shadow(finish(img, n, n), (4, 6), 5)


def pad_button(letter, colour, n=128):
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    d.ellipse((s * 0.04, s * 0.04, s * 0.96, s * 0.96), fill=(25, 25, 28, 255))
    d.ellipse((s * 0.1, s * 0.1, s * 0.9, s * 0.9), fill=(45, 45, 50, 255))
    f = font("segoeuib.ttf", int(s * 0.56))
    bb = d.textbbox((0, 0), letter, font=f)
    d.text((s / 2 - (bb[2] + bb[0]) / 2, s / 2 - (bb[3] + bb[1]) / 2), letter, font=f, fill=colour)
    return finish(img, n, n)


def shoulder(label, n=128):
    w, h = int(n * 1.5), n
    img = canvas(w, h)
    sw, sh = w * SS, h * SS
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((sw * 0.03, sh * 0.18, sw * 0.97, sh * 0.82), radius=sh * 0.3, fill=(25, 25, 28, 255))
    d.rounded_rectangle((sw * 0.07, sh * 0.25, sw * 0.93, sh * 0.75), radius=sh * 0.25, fill=(50, 50, 56, 255))
    f = font("segoeuib.ttf", int(sh * 0.36))
    bb = d.textbbox((0, 0), label, font=f)
    d.text((sw / 2 - (bb[2] + bb[0]) / 2, sh / 2 - (bb[3] + bb[1]) / 2), label, font=f, fill=(240, 240, 240, 255))
    return finish(img, w, h)


def dpad(direction, n=128):
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    d.ellipse((s * 0.04, s * 0.04, s * 0.96, s * 0.96), fill=(25, 25, 28, 255))
    arm = s * 0.17
    c = s / 2
    grey = (95, 95, 102, 255)
    d.rounded_rectangle((c - arm, s * 0.17, c + arm, s * 0.83), radius=s * 0.04, fill=grey)
    d.rounded_rectangle((s * 0.17, c - arm, s * 0.83, c + arm), radius=s * 0.04, fill=grey)
    hi = (250, 250, 250, 255)
    boxes = {
        "right": (c + arm * 0.9, c - arm, s * 0.83, c + arm),
        "left": (s * 0.17, c - arm, c - arm * 0.9, c + arm),
        "up": (c - arm, s * 0.17, c + arm, c - arm * 0.9),
        "down": (c - arm, c + arm * 0.9, c + arm, s * 0.83),
    }
    d.rounded_rectangle(boxes[direction], radius=s * 0.04, fill=hi)
    return finish(img, n, n)


def keycap(n=128):
    w = n
    img = canvas(w, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((s * 0.04, s * 0.06, s * 0.96, s * 0.96), radius=s * 0.16, fill=(150, 150, 158, 255))
    d.rounded_rectangle((s * 0.08, s * 0.06, s * 0.92, s * 0.84), radius=s * 0.13, fill=(238, 238, 242, 255))
    return finish(img, w, n)


def arrow_key(direction, n=128):
    img = keycap(n)
    big = img.resize((n * SS, n * SS), Image.LANCZOS)
    s = n * SS
    d = ImageDraw.Draw(big)
    c, top = s / 2, s * 0.45
    w = s * 0.17
    if direction == "left":
        pts = [(c - w, top), (c + w * 0.8, top - w), (c + w * 0.8, top + w)]
    else:
        pts = [(c + w, top), (c - w * 0.8, top - w), (c - w * 0.8, top + w)]
    d.polygon(pts, fill=(30, 30, 36, 255))
    return finish(big, n, n)


def header(w=760, h=170, text="SLOTS", glow=((255, 40, 180, 255), (255, 90, 210, 255)), tube=((255, 235, 250, 255), (255, 120, 220, 255))):
    img = canvas(w, h)
    sw, sh = w * SS, h * SS
    f = font("seguibl.ttf", int(sh * 0.62))
    d = ImageDraw.Draw(img)
    bb = d.textbbox((0, 0), text, font=f)
    if bb[2] - bb[0] > sw * 0.9:
        f = font("seguibl.ttf", int(sh * 0.62 * sw * 0.9 / (bb[2] - bb[0])))
        bb = d.textbbox((0, 0), text, font=f)
    tx, ty = sw / 2 - (bb[2] + bb[0]) / 2, sh / 2 - (bb[3] + bb[1]) / 2
    # Neon glow in two passes, then the tube.
    for blur, col in ((sh * 0.09, glow[0]), (sh * 0.035, glow[1])):
        g = Image.new("RGBA", img.size, (0, 0, 0, 0))
        ImageDraw.Draw(g).text((tx, ty), text, font=f, fill=col, stroke_width=int(sh * 0.02), stroke_fill=col)
        img.alpha_composite(g.filter(ImageFilter.GaussianBlur(blur)))
    t = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(t).text((tx, ty), text, font=f, fill=tube[0], stroke_width=int(sh * 0.012), stroke_fill=tube[1])
    img.alpha_composite(t)
    return finish(img, w, h)


def app_icon(n=256):
    """The phone app's round icon (the phone's home screen icons are discs)."""
    img = canvas(n, n)
    s = n * SS
    m = Image.new("L", img.size, 0)
    ImageDraw.Draw(m).ellipse((0, 0, s - 1, s - 1), fill=255)
    paste_masked(img, radial(img.size, (s * 0.4, s * 0.3), s * 0.8, (150, 40, 190, 255), (40, 8, 70, 255)), m)
    d = ImageDraw.Draw(img)
    d.ellipse((s * 0.06, s * 0.06, s * 0.94, s * 0.94), outline=(255, 205, 90, 255), width=int(s * 0.035))
    # Bulbs around the rim, like a marquee.
    import math
    for k in range(16):
        a = k * math.tau / 16
        cx, cy = s / 2 + math.cos(a) * s * 0.405, s / 2 + math.sin(a) * s * 0.405
        r = s * 0.022
        d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(255, 240, 200, 255))
    img = finish(img, n, n)
    seven_img = seven(int(n * 0.62))
    img.alpha_composite(seven_img, ((n - seven_img.width) // 2, (n - seven_img.height) // 2 + int(n * 0.02)))
    return img


def logo():
    """The ScamDuel word mark: an online casino's neon green."""
    return header(900, 170, "ScamDuel", ((20, 255, 140, 255), (90, 255, 170, 255)), ((235, 255, 245, 255), (60, 230, 140, 255)))


def peg(n=48):
    img = canvas(n, n)
    s = n * SS
    glossy_disc(img, (s * 0.06, s * 0.06, s * 0.94, s * 0.94), (255, 255, 255, 255), (170, 180, 205, 255), (120, 130, 160, 255))
    return finish(img, n, n)


def ball(n=64):
    img = canvas(n, n)
    s = n * SS
    glossy_disc(img, (s * 0.05, s * 0.05, s * 0.95, s * 0.95), (255, 170, 230, 255), (225, 20, 130, 255), (150, 0, 80, 255))
    return finish(img, n, n)


def rocket(n=256, angle=-38):
    """A cartoon rocket flying up and to the right (drawn upright, then turned). GTA-style innuendo: a straight
    shaft, a bulbous helmet of a nose cone with a rim, and two round booster pods at the base. Still a rocket."""
    from PIL import ImageChops
    img = canvas(n, n)
    s = n * SS
    cx = s / 2
    red_in, red_out, red_rim = (255, 120, 140, 255), (215, 40, 75, 255), (150, 20, 50, 255)
    # Booster pods: two glossy balls either side of the base.
    for side in (-1, 1):
        px = cx + side * s * 0.095
        glossy_disc(img, (px - s * 0.105, s * 0.67, px + s * 0.105, s * 0.88), red_in, red_out, red_rim)
    # Shaft: a straight cylinder, shaded left to right, a little veined with rivets.
    m = Image.new("L", img.size, 0)
    md = ImageDraw.Draw(m)
    md.rectangle((cx - s * 0.095, s * 0.22, cx + s * 0.095, s * 0.8), fill=255)
    md.ellipse((cx - s * 0.095, s * 0.74, cx + s * 0.095, s * 0.84), fill=255)
    xs = np.linspace(0, 1, img.size[0], dtype=np.float32)[None, :, None]
    a, b = np.array((255, 255, 255, 255), np.float32), np.array((150, 160, 185, 255), np.float32)
    t = np.clip(np.abs(xs - 0.46) * 7, 0, 1)
    body = Image.fromarray(np.broadcast_to(a * (1 - t) + b * t, (img.size[1], img.size[0], 4)).astype(np.uint8), "RGBA")
    paste_masked(img, body, m)
    d = ImageDraw.Draw(img)
    for y in (0.5, 0.62):
        d.line((cx - s * 0.095, s * y, cx + s * 0.095, s * y), fill=(140, 150, 175, 255), width=int(s * 0.008))
    # Nose: a domed helmet, a touch wider than the shaft, with a ridge where it meets it.
    glossy_disc(img, (cx - s * 0.13, s * 0.05, cx + s * 0.13, s * 0.33), red_in, red_out, red_rim)
    d = ImageDraw.Draw(img)
    d.ellipse((cx - s * 0.135, s * 0.25, cx + s * 0.135, s * 0.31), fill=red_rim)
    d.ellipse((cx - s * 0.12, s * 0.245, cx + s * 0.12, s * 0.285), fill=red_out)
    # Window.
    r = s * 0.055
    wy = s * 0.42
    d.ellipse((cx - r, wy - r, cx + r, wy + r), fill=(70, 190, 255, 255), outline=(90, 100, 130, 255), width=int(s * 0.016))
    d.ellipse((cx - r * 0.5, wy - r * 0.6, cx - r * 0.05, wy - r * 0.15), fill=(220, 245, 255, 255))
    # Nozzle between the pods.
    d.polygon([(cx - s * 0.05, s * 0.82), (cx + s * 0.05, s * 0.82), (cx + s * 0.07, s * 0.87), (cx - s * 0.07, s * 0.87)], fill=(90, 95, 115, 255))
    img = img.rotate(angle, resample=Image.BICUBIC, center=(cx, s * 0.5))
    return finish(img, n, n)


def flame(w=96, h=160):
    """The rocket's exhaust: a teardrop, white at the nozzle to orange to clear."""
    img = canvas(w, h)
    sw, sh = w * SS, h * SS
    for k, (col, f) in enumerate((((255, 90, 20, 200), 1.0), ((255, 170, 40, 230), 0.72), ((255, 245, 200, 255), 0.42))):
        layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
        hw = sw * 0.42 * f
        ImageDraw.Draw(layer).polygon([(sw / 2 - hw, 0), (sw / 2 + hw, 0), (sw / 2, sh * (0.98 * f + 0.02))], fill=col)
        ImageDraw.Draw(layer).ellipse((sw / 2 - hw, -hw, sw / 2 + hw, hw), fill=col)
        img.alpha_composite(layer.filter(ImageFilter.GaussianBlur(sw * 0.04)))
    return finish(img, w, h)


def rocket_burn(n=256, angle=-38, length=1.0):
    """The rocket with its exhaust (`length` of the flame, for flicker), turned like `rocket`."""
    s = n * SS
    body = rocket(n, 0).resize((int(s * 0.7), int(s * 0.7)), Image.LANCZOS)
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    fl = flame(96, 160)
    fw, fh = int(s * 0.16), int(s * 0.34 * length)
    img.alpha_composite(fl.resize((fw, fh), Image.LANCZOS), (int(s / 2 - fw / 2), int(s * 0.64)))
    img.alpha_composite(body, (int(s * 0.15), int(s * 0.04)))
    img = img.rotate(angle, resample=Image.BICUBIC, center=(s / 2, s / 2))
    return finish(img, n, n)


def boom(n=256):
    """The crash: a jagged burst."""
    import math
    img = canvas(n, n)
    s = n * SS
    for col, rr in (((255, 60, 40, 255), 0.48), ((255, 150, 30, 255), 0.36), ((255, 235, 120, 255), 0.22)):
        pts = []
        for k in range(28):
            a = k * math.tau / 28
            r = s * rr * (1.0 if k % 2 == 0 else 0.62)
            pts.append((s / 2 + math.cos(a) * r, s / 2 + math.sin(a) * r))
        layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
        ImageDraw.Draw(layer).polygon(pts, fill=col)
        img.alpha_composite(layer.filter(ImageFilter.GaussianBlur(s * 0.004)))
    return finish(img, n, n)


def plinko_icon(n=256):
    """The lobby card's picture for Plinko: a triangle of pegs and a falling ball."""
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    r = s * 0.032
    for row in range(5):
        for k in range(row + 3):
            x = s / 2 + (k - (row + 2) / 2) * s * 0.15
            y = s * 0.3 + row * s * 0.13
            d.ellipse((x - r, y - r, x + r, y + r), fill=(235, 240, 255, 255))
    glossy_disc(img, (s * 0.5, s * 0.06, s * 0.64, s * 0.2), (255, 170, 230, 255), (225, 20, 130, 255), (150, 0, 80, 255))
    cols = [(255, 60, 90, 255), (255, 150, 40, 255), (255, 220, 60, 255), (255, 150, 40, 255), (255, 60, 90, 255)]
    for k, c in enumerate(cols):
        x = s * 0.15 + k * s * 0.145
        d.rounded_rectangle((x, s * 0.86, x + s * 0.12, s * 0.94), radius=s * 0.02, fill=c)
    return finish(img, n, n)


def gem(n=160):
    """A cut green gem (a safe tile)."""
    import math
    img = canvas(n, n)
    s = n * SS
    cx, cy = s / 2, s / 2
    top, girdle, bottom = s * 0.18, s * 0.40, s * 0.86
    w = s * 0.40
    tw = s * 0.22
    d = ImageDraw.Draw(img)
    # Crown facets.
    d.polygon([(cx - tw, top), (cx + tw, top), (cx + w, girdle), (cx - w, girdle)], fill=(70, 235, 150, 255))
    d.polygon([(cx - tw, top), (cx, top), (cx - w * 0.35, girdle), (cx - w, girdle)], fill=(130, 255, 195, 255))
    d.polygon([(cx, top), (cx + tw, top), (cx + w, girdle), (cx + w * 0.35, girdle)], fill=(40, 200, 120, 255))
    # Pavilion facets.
    d.polygon([(cx - w, girdle), (cx - w * 0.35, girdle), (cx, bottom)], fill=(30, 190, 110, 255))
    d.polygon([(cx - w * 0.35, girdle), (cx + w * 0.35, girdle), (cx, bottom)], fill=(20, 160, 95, 255))
    d.polygon([(cx + w * 0.35, girdle), (cx + w, girdle), (cx, bottom)], fill=(10, 120, 70, 255))
    d.line([(cx - w, girdle), (cx + w, girdle)], fill=(200, 255, 225, 255), width=int(s * 0.012))
    # A glint.
    g = Image.new("RGBA", img.size, (0, 0, 0, 0))
    gd = ImageDraw.Draw(g)
    r = s * 0.05
    gd.ellipse((cx - tw * 0.6 - r, top + s * 0.06 - r, cx - tw * 0.6 + r, top + s * 0.06 + r), fill=(255, 255, 255, 230))
    img.alpha_composite(g.filter(ImageFilter.GaussianBlur(s * 0.012)))
    img = shadow(img, (0, int(s * 0.02)), s * 0.03, 120)
    return finish(img, n, n)


def mine(n=160):
    """A round bomb with a lit fuse (a mine)."""
    img = canvas(n, n)
    s = n * SS
    glow = radial(img.size, (s * 0.48, s * 0.56), s * 0.48, (255, 60, 60, 150), (255, 60, 60, 0))
    img.alpha_composite(glow)
    glossy_disc(img, (s * 0.2, s * 0.28, s * 0.76, s * 0.84), (110, 110, 125, 255), (20, 20, 28, 255), (5, 5, 10, 255))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((s * 0.52, s * 0.2, s * 0.66, s * 0.34), radius=s * 0.02, fill=(60, 60, 70, 255))
    d.line([(s * 0.6, s * 0.2), (s * 0.66, s * 0.12), (s * 0.74, s * 0.1)], fill=(200, 170, 120, 255), width=int(s * 0.025))
    spark = Image.new("RGBA", img.size, (0, 0, 0, 0))
    ImageDraw.Draw(spark).ellipse((s * 0.71, s * 0.05, s * 0.81, s * 0.15), fill=(255, 220, 90, 255))
    img.alpha_composite(spark.filter(ImageFilter.GaussianBlur(s * 0.01)))
    return finish(img, n, n)


def mines_icon(n=256):
    """The lobby card's picture for Mines: a 3 x 3 of tiles, gems and one bomb."""
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    gm, mn = gem(64), mine(64)
    cells = []
    for r in range(3):
        for c in range(3):
            x0, y0 = s * (0.08 + c * 0.29), s * (0.08 + r * 0.29)
            d.rounded_rectangle((x0, y0, x0 + s * 0.26, y0 + s * 0.26), radius=s * 0.03, fill=(40, 48, 80, 255))
            cells.append((int(x0 / SS), int(y0 / SS)))
    img = finish(img, n, n)
    for k, (x, y) in enumerate(cells):
        if k in (0, 4, 5, 7):
            img.alpha_composite(gm.resize((int(n * 0.22), int(n * 0.22)), Image.LANCZOS), (x + int(n * 0.02), y + int(n * 0.02)))
        elif k == 2:
            img.alpha_composite(mn.resize((int(n * 0.22), int(n * 0.22)), Image.LANCZOS), (x + int(n * 0.02), y + int(n * 0.02)))
    return img


def roulette_icon(n=256):
    """The lobby card's picture for Roulette: a wheel from above (pockets, a hub, the ball)."""
    import math
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    cx = cy = s / 2
    d.ellipse((s * 0.04, s * 0.04, s * 0.96, s * 0.96), fill=(120, 70, 30, 255))
    d.ellipse((s * 0.08, s * 0.08, s * 0.92, s * 0.92), fill=(60, 30, 15, 255))
    for k in range(37):
        a0, a1 = k * 360 / 37 - 90, (k + 1) * 360 / 37 - 90
        col = (30, 160, 80, 255) if k == 0 else ((200, 30, 45, 255) if k % 2 else (20, 20, 25, 255))
        d.pieslice((s * 0.1, s * 0.1, s * 0.9, s * 0.9), a0, a1, fill=col)
    d.ellipse((s * 0.27, s * 0.27, s * 0.73, s * 0.73), fill=(150, 95, 40, 255))
    d.ellipse((s * 0.33, s * 0.33, s * 0.67, s * 0.67), fill=(210, 160, 70, 255))
    for k in range(4):
        a = k * math.pi / 2
        d.line([(cx, cy), (cx + math.cos(a) * s * 0.17, cy + math.sin(a) * s * 0.17)], fill=(250, 220, 140, 255), width=int(s * 0.02))
    d.ellipse((cx - s * 0.05, cy - s * 0.05, cx + s * 0.05, cy + s * 0.05), fill=(250, 225, 150, 255))
    img = finish(img, n, n)
    b = Image.new("RGBA", (n * SS, n * SS), (0, 0, 0, 0))
    glossy_disc(b, (s * 0.66, s * 0.16, s * 0.76, s * 0.26), (255, 255, 255, 255), (190, 190, 200, 255), (150, 150, 160, 255))
    img.alpha_composite(finish(b, n, n))
    return img


def chip(n=96):
    """A casino chip from above: a coloured disc with white edge stripes and an inner ring."""
    import math
    img = canvas(n, n)
    s = n * SS
    d = ImageDraw.Draw(img)
    d.ellipse((s * 0.03, s * 0.03, s * 0.97, s * 0.97), fill=(235, 180, 40, 255))
    for k in range(8):
        a0 = k * 45 + 10
        d.pieslice((s * 0.03, s * 0.03, s * 0.97, s * 0.97), a0, a0 + 18, fill=(255, 250, 235, 255))
    d.ellipse((s * 0.17, s * 0.17, s * 0.83, s * 0.83), fill=(200, 140, 20, 255))
    d.ellipse((s * 0.22, s * 0.22, s * 0.78, s * 0.78), fill=(250, 200, 70, 255), outline=(255, 245, 215, 255), width=int(s * 0.02))
    img = shadow(img, (0, int(s * 0.015)), s * 0.02, 140)
    return finish(img, n, n)


def ring(n=256, width=9):
    """The selection ring drawn around the app's icon (as the phone draws its own)."""
    img = canvas(n, n)
    s = n * SS
    w = width * SS
    ImageDraw.Draw(img).ellipse((w / 2, w / 2, s - w / 2, s - w / 2), outline=(255, 255, 255, 255), width=w)
    return finish(img, n, n)


def pill(w=340, h=128):
    """The phone's name pill under the home screen (shown 12% wider than drawn: drawn wide, then narrowed)."""
    ww = int(w * 1.12)
    img = Image.new("RGBA", (ww * SS, h * SS), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((0, 0, ww * SS - 1, h * SS - 1), radius=h * SS // 2, fill=(110, 116, 150, 255))
    m = int(3 * SS)
    d.rounded_rectangle((m, m, ww * SS - 1 - m, h * SS - 1 - m), radius=h * SS // 2 - m, fill=(33, 36, 60, 255))
    return img.resize((w, h), Image.LANCZOS)


def reel_shade(w=16, h=256):
    """Darkening toward the reel's top and bottom (a turning drum)."""
    y = np.linspace(-1, 1, h, dtype=np.float32)
    a = (np.abs(y) ** 2.2 * 235).astype(np.uint8)
    arr = np.zeros((h, w, 4), np.uint8)
    arr[..., 3] = a[:, None]
    return Image.fromarray(arr, "RGBA")


def glow(n=256, colour=(255, 210, 80)):
    y, x = np.mgrid[0:n, 0:n].astype(np.float32)
    d = np.sqrt((x - n / 2) ** 2 + (y - n / 2) ** 2) / (n / 2)
    a = (np.clip(1 - d, 0, 1) ** 2 * 255).astype(np.uint8)
    arr = np.zeros((n, n, 4), np.uint8)
    arr[..., 0], arr[..., 1], arr[..., 2] = colour
    arr[..., 3] = a
    return Image.fromarray(arr, "RGBA")


def coin(n=96):
    """A gold coin face-on with a dollar sign (the win bursts spin it by squashing it)."""
    img = canvas(n, n)
    s = n * SS
    glossy_disc(img, (s * 0.04, s * 0.04, s * 0.96, s * 0.96), (255, 236, 140, 255), (214, 150, 20, 255), (170, 110, 10, 255))
    d = ImageDraw.Draw(img)
    d.ellipse((s * 0.2, s * 0.2, s * 0.8, s * 0.8), outline=(190, 125, 15, 255), width=int(s * 0.03))
    f = font("arialbd.ttf", int(s * 0.5))
    d.text((s * 0.5, s * 0.52), "$", font=f, fill=(165, 105, 10, 255), anchor="mm")
    return finish(img, n, n)


def sparkle(n=64):
    """A four-pointed glint with a soft glow."""
    y, x = np.mgrid[0:n, 0:n].astype(np.float32)
    dx, dy = np.abs(x - n / 2) / (n / 2), np.abs(y - n / 2) / (n / 2)
    star = np.clip(1 - (np.sqrt(dx) + np.sqrt(dy)), 0, 1) ** 0.8
    halo = np.clip(1 - np.sqrt(dx ** 2 + dy ** 2), 0, 1) ** 3 * 0.5
    a = (np.clip(star + halo, 0, 1) * 255).astype(np.uint8)
    arr = np.zeros((n, n, 4), np.uint8)
    arr[..., 0], arr[..., 1], arr[..., 2] = 255, 245, 200
    arr[..., 3] = a
    return Image.fromarray(arr, "RGBA")


def write(name, img):
    img = img.convert("RGBA")
    w, h = img.size
    with open(os.path.join(OUT, name + ".bin"), "wb") as f:
        f.write(struct.pack("<II", w, h))
        f.write(img.tobytes())
    return img


def main():
    os.makedirs(OUT, exist_ok=True)
    sprites = [
        ("sym_cherry", cherry()), ("sym_lemon", lemon()), ("sym_bell", bell()),
        ("sym_bar", bar()), ("sym_seven", seven()),
        ("btn_a", pad_button("A", (110, 200, 70, 255))), ("btn_b", pad_button("B", (230, 70, 70, 255))),
        ("btn_x", pad_button("X", (70, 140, 240, 255))), ("btn_y", pad_button("Y", (240, 200, 50, 255))),
        ("btn_lb", shoulder("LB")), ("btn_rb", shoulder("RB")),
        ("btn_dpad_right", dpad("right")), ("btn_dpad_left", dpad("left")),
        ("btn_dpad_up", dpad("up")), ("btn_dpad_down", dpad("down")),
        ("keycap", keycap()), ("header", header()), ("reel_shade", reel_shade()), ("glow", glow()),
        ("key_left", arrow_key("left")), ("key_right", arrow_key("right")),
        ("app_icon", app_icon()), ("ring", ring()), ("pill", pill()),
        ("logo", logo()), ("peg", peg()), ("ball", ball()), ("rocket", rocket()), ("rocket_burn1", rocket_burn(length=1.0)), ("rocket_burn2", rocket_burn(length=0.75)),
        ("boom", boom()), ("plinko_icon", plinko_icon()),
        ("gem", gem()), ("mine", mine()), ("mines_icon", mines_icon()), ("roulette_icon", roulette_icon()), ("chip", chip()),
        ("coin", coin()), ("sparkle", sparkle()),
    ]
    imgs = [write(n, i) for n, i in sprites]
    # Contact sheet on a dark background.
    sheet = Image.new("RGBA", (1400, 1000), (24, 20, 34, 255))
    x = y = 20
    row_h = 0
    for img in imgs:
        if x + img.width > 1380:
            x, y = 20, y + row_h + 20
            row_h = 0
        sheet.alpha_composite(img, (x, y))
        x += img.width + 20
        row_h = max(row_h, img.height)
    sheet.convert("RGB").save(os.path.join(HERE, "preview.png"))
    print("wrote", len(imgs), "sprites")


if __name__ == "__main__":
    sys.exit(main())
