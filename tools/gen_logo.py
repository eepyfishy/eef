"""Generate eef/eve o-v-o logo icons and the tray intro animation (Pillow only).
Usage: python gen_logo.py OUTDIR
Geometry is in a 256x256 design space; strokes are supersampled 8x and downscaled.
crates/tray/src/logo.rs draws the same geometry for the tray at run time."""
import math, os, sys
from PIL import Image, ImageDraw
R, CY, DX, HALF = 34.7, 122.5, 79.3, 22.0
LCX, RCX, TIP = 128 - DX, 128 + DX, CY + R
LIGHT, DARK, TILE = (244, 244, 246, 255), (17, 17, 20, 255), (13, 13, 16, 255)
SS = 8
def circ(cx, n=120):  # starts at the lens's inner edge (toward the v)
    a0 = math.pi if cx > 128 else 0.0
    sgn = 1 if cx > 128 else -1
    return [(cx + R * math.cos(a0 + sgn * 2 * math.pi * i / n), CY + R * math.sin(a0 + sgn * 2 * math.pi * i / n)) for i in range(n + 1)]
def partial(pts, f):
    if f <= 0: return []
    if f >= 1: return pts
    L = [0.0]
    for a, b in zip(pts, pts[1:]): L.append(L[-1] + math.dist(a, b))
    tgt, out = L[-1] * f, [pts[0]]
    for i in range(1, len(pts)):
        if L[i] <= tgt: out.append(pts[i]); continue
        a, b = pts[i - 1], pts[i]; k = (tgt - L[i - 1]) / (L[i] - L[i - 1])
        out.append((a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k)); break
    return out
def mirror(p): return [(256 - x, y) for x, y in p]
VARM = [(128, TIP), (128 + HALF, CY)]
BRIDGE = [(128 + HALF, CY), (RCX - R, CY)]
LENS = circ(RCX)
def strokes(progress=None):
    """List of polylines. progress None = full logo; else 0..1 intro timeline (v, then bridge, then lenses)."""
    if progress is None: a = b = c = 1.0
    else:
        e = lambda x: x * x * (3 - 2 * x)
        cl = lambda x: max(0.0, min(1.0, x))
        a, b, c = e(cl(progress / 0.28)), e(cl((progress - 0.28) / 0.32)), e(cl((progress - 0.60) / 0.40))
    out = []
    for piece, f in ((VARM, a), (BRIDGE, b), (LENS, c)):
        p = partial(piece, f)
        if p: out += [p, mirror(p)]
    return out
def render(px, color, sw, progress=None, bg=None, tile=False, scale=1.0):
    S = px * SS; k = S / 256.0
    im = Image.new('RGBA', (S, S), (0, 0, 0, 0)); d = ImageDraw.Draw(im)
    if tile: d.rounded_rectangle((0, 0, S - 1, S - 1), radius=int(56 * k), fill=bg)
    elif bg: d.rectangle((0, 0, S, S), fill=bg)
    T = lambda x, y: ((128 + (x - 128) * scale) * k, (128 + (y - 125) * scale) * k)
    w = sw * k * scale
    for line in strokes(progress):
        pts = [T(x, y) for x, y in line]
        if len(pts) >= 2: d.line(pts, fill=color, width=max(1, round(w)), joint='curve')
        for x, y in (pts[0], pts[-1]):  # round caps
            d.ellipse((x - w / 2, y - w / 2, x + w / 2, y + w / 2), fill=color)
    return im.resize((px, px), Image.LANCZOS)
def stroke_for(px): return 9 if px >= 40 else 18
def main(out):
    os.makedirs(out, exist_ok=True)
    sizes = (256, 128, 64, 48, 40, 32, 24, 20, 16)
    for name, col in (('light-on-dark', LIGHT), ('dark-on-light', DARK)):
        ims = [render(p, col, stroke_for(p)) for p in sizes]
        ims[0].save(os.path.join(out, f'eve-tray-{name}.ico'), sizes=[(p, p) for p in sizes], append_images=ims[1:])
        render(512, col, 9).save(os.path.join(out, f'eve-logo-{name}-512.png'))
        # intro animation: 36 frames forward (~1.2 s at 30 fps); play reversed to hide
        for p in (16, 20, 24, 32):
            n = 36; strip = Image.new('RGBA', (p * n, p), (0, 0, 0, 0))
            for i in range(n): strip.paste(render(p, col, stroke_for(p), progress=(i + 1) / n), (i * p, 0))
            strip.save(os.path.join(out, f'eve-tray-intro-{name}-{p}.png'))
    apps = [render(p, LIGHT, 11 if p >= 40 else 20, bg=TILE, tile=True, scale=0.76) for p in sizes]
    apps[0].save(os.path.join(out, 'eve-app.ico'), sizes=[(p, p) for p in sizes], append_images=apps[1:])
if __name__ == '__main__': main(sys.argv[1] if len(sys.argv) > 1 else 'icons')
