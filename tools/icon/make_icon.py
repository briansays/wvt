# Draws assets/wvt-icon.png (1024x1024): the macOS icon grid (an 824 px rounded
# square), a viridis waterfall and a spectrum trace, as in the wvt window.
import math, random, sys
from PIL import Image, ImageDraw, ImageFilter
S = 1024; M = 100; R = 185          # canvas, margin, corner radius (Apple grid)
out = sys.argv[1]
random.seed(7)
VIR = [(68,1,84),(72,40,120),(62,74,137),(49,104,142),(38,130,142),(31,158,137),(53,183,121),(109,205,89),(180,222,44),(253,231,37)]
def viridis(t):
    t = max(0.0, min(1.0, t)) * (len(VIR) - 1); i = int(t); f = t - i
    a = VIR[i]; b = VIR[min(i + 1, len(VIR) - 1)]
    return tuple(int(a[k] + (b[k] - a[k]) * f) for k in range(3))
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle([M, M, S - M, S - M], R, fill=255)
body = Image.new("RGBA", (S, S), (16, 16, 19, 255))
d = ImageDraw.Draw(body)
# the waterfall: the lower part
x0, x1 = M + 70, S - M - 70
wy0, wy1 = 470, S - M - 70
carriers = [(0.20, 0.010, 0.9), (0.38, 0.008, 0.75), (0.62, 0.05, 1.0), (0.82, 0.012, 0.6)]
def level(u, row):
    v = 0.12 + 0.05 * random.random()
    for c, w, a in carriers:
        if c == 0.82 and (row // 22) % 2: continue          # a pulsed carrier
        v += a * math.exp(-((u - c) / w) ** 2)
    chirp = 0.15 + 0.6 * row / (wy1 - wy0)                    # a sweep
    v += 0.8 * math.exp(-((u - chirp) / 0.006) ** 2)
    return v
for y in range(wy0, wy1, 4):
    for x in range(x0, x1, 4):
        d.rectangle([x, y, x + 3, y + 3], fill=viridis(level((x - x0) / (x1 - x0), y - wy0)))
# the spectrum: the upper part
sy0, sy1 = M + 80, 430
d.rectangle([x0, sy0, x1, sy1], fill=(22, 22, 27))
pts = []
for x in range(x0, x1 + 1, 2):
    u = (x - x0) / (x1 - x0)
    v = 0.08 + 0.03 * random.random()
    for c, w, a in carriers: v += a * math.exp(-((u - c) / (w * 1.4)) ** 2)
    pts.append((x, sy1 - 18 - v / 1.15 * (sy1 - sy0 - 50)))
glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ImageDraw.Draw(glow).line(pts, fill=(90, 200, 255, 160), width=22, joint="curve")
body = Image.alpha_composite(body, glow.filter(ImageFilter.GaussianBlur(10)))
ImageDraw.Draw(body).line(pts, fill=(140, 220, 255, 255), width=9, joint="curve")
img.paste(body, (0, 0), mask)
# a soft shadow under the square, as the macOS icons have
shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ImageDraw.Draw(shadow).rounded_rectangle([M, M + 12, S - M, S - M + 12], R, fill=(0, 0, 0, 110))
shadow = shadow.filter(ImageFilter.GaussianBlur(14))
img = Image.alpha_composite(shadow, img)
img.save(out, optimize=True)
