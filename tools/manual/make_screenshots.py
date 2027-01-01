#!/usr/bin/env python3
"""Makes the screenshots of docs/MANUAL.md: assets/manual/*.png.

    pip install numpy pillow
    python3 tools/manual/make_screenshots.py [--wvt build/wvt] [--iqgen build/iqgen] [NAME ...]

Run it again when the window changes. Each picture comes from the headless
window (wvt --headless --screenshot), so it needs no display. The recordings
come from iqgen, from the signal generator of wvt, and from the functions
below. NAME makes only those pictures. --keep DIR keeps the recordings.

A state that has no command-line option (markers, a region) comes from a file
session: the script writes one with --session-out, changes it, and opens it.
The numbered circles are in window pixels, before the crop.
"""
import argparse, concurrent.futures, copy, json, math, os, shutil, subprocess, sys, tempfile
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
SIZE = (1280, 800)
ACCENT = (255, 176, 32)
ANALYSIS = (60, 60, 990, 690)      # the Analysis window at 1280x800: x0 y0 x1 y1
SUPPRESS = (90, 75, 1050, 735)     # the Suppression window at 1280x900


def write_sigmf(path, x, rate, fc):
    x = x / np.max(np.abs(np.concatenate([x.real, x.imag]))) * 0.7
    out = np.empty(2 * len(x), np.int16)
    out[0::2] = np.round(x.real * 32767)
    out[1::2] = np.round(x.imag * 32767)
    out.tofile(f"{path}.sigmf-data")
    Path(f"{path}.sigmf-meta").write_text(json.dumps({
        "global": {"core:datatype": "ci16_le", "core:sample_rate": rate, "core:version": "1.0.0"},
        "captures": [{"core:sample_start": 0, "core:frequency": fc}], "annotations": []}))


def noise(rng, n, level):
    return level * (rng.standard_normal(n) + 1j * rng.standard_normal(n)) / math.sqrt(2)


def make_qpsk(d):
    """QPSK, 100 kBd, root raised cosine 0.35, 5 kHz off the center, 25 dB SNR."""
    rng = np.random.default_rng(1)
    sps, nsym, beta = 10, 20000, 0.35
    sym = np.exp(1j * (np.pi / 4 + np.pi / 2 * rng.integers(0, 4, nsym)))
    t = np.arange(-8 * sps, 8 * sps + 1) / sps
    h = np.empty_like(t)
    for i, v in enumerate(t):
        if abs(v) < 1e-9:
            h[i] = 1 - beta + 4 * beta / np.pi
        elif abs(abs(v) - 1 / (4 * beta)) < 1e-9:
            h[i] = beta / math.sqrt(2) * ((1 + 2 / np.pi) * math.sin(np.pi / (4 * beta))
                                          + (1 - 2 / np.pi) * math.cos(np.pi / (4 * beta)))
        else:
            h[i] = ((math.sin(np.pi * v * (1 - beta)) + 4 * beta * v * math.cos(np.pi * v * (1 + beta)))
                    / (np.pi * v * (1 - (4 * beta * v) ** 2)))
    up = np.zeros(nsym * sps, complex)
    up[::sps] = sym
    # Raised cosine in total: the eye and the constellation are open.
    h = np.convolve(h, h, "same")
    x = np.convolve(up, h / np.max(h), "same")
    n = np.arange(len(x))
    x = x * np.exp(2j * np.pi * 5e3 / 1e6 * n)
    x += noise(rng, len(x), np.sqrt(np.mean(np.abs(x) ** 2)) * 10 ** (-25 / 20))
    write_sigmf(d / "qpsk", x, 1000000, 433920000)


def make_frames(d):
    """2-FSK, 10 kBd, frames of 96 bits: 0xaaaa, 0x2dd4, a counter, 56 bits of data."""
    rng = np.random.default_rng(2)
    bits = []
    for c in range(64):
        head = f"{0xaaaa:016b}{0x2dd4:016b}{c:08b}"
        bits += [int(b) for b in head] + list(rng.integers(0, 2, 56))
    f = np.repeat(np.where(np.array(bits) == 1, 10e3, -10e3), 20)
    x = np.exp(2j * np.pi * np.cumsum(f) / 200e3)
    write_sigmf(d / "frames", x + noise(rng, len(x), 0.03), 200000, 868300000)


def make_echo(d):
    """A coherent chirp train with three echoes: one stands still, two move."""
    rng = np.random.default_rng(3)
    fs, pri, pw, bw, n = 5e6, 1000, 100, 2e6, 260
    t = np.arange(pw) / fs
    p = np.exp(1j * np.pi * (bw / (pw / fs)) * (t - pw / fs / 2) ** 2)
    x = noise(rng, pri * (n + 1), 0.02)
    for k in range(n):
        s = 200 + k * pri
        for delay, dop, a in ((0, 0, 1), (200, 0, 0.1), (325, 900, 0.05), (500, -1400, 0.03)):
            x[s + delay:s + delay + pw] += a * p * np.exp(2j * np.pi * dop * (s + delay) / fs)
    write_sigmf(d / "echo", x, int(fs), 3000000000)


class Shots:
    def __init__(self, wvt, iqgen, work, only):
        self.wvt, self.iqgen, self.d, self.only = wvt, iqgen, work, only
        self.env = dict(os.environ, HOME=str(work / "home"))
        (work / "home").mkdir(exist_ok=True)
        # A short history: the live waterfall is full after the 90 rows that --screenshot waits for.
        (work / "wvt.conf").write_text("live.history_rows = 90\n")
        self.pool, self.jobs = concurrent.futures.ThreadPoolExecutor(4), []
        try:
            self.font = ImageFont.truetype(str(next((ROOT / "third_party").rglob("Roboto-Medium.ttf"))), 17)
        except StopIteration:
            self.font = ImageFont.load_default(17)

    def run(self, *args):
        cmd = [str(a) for a in args]
        r = subprocess.run(cmd, cwd=self.d, env=self.env, capture_output=True, text=True)
        if r.returncode:
            sys.exit(f"{' '.join(cmd)}\nexit code {r.returncode}\n{r.stdout}{r.stderr}")
        return r.stdout + r.stderr

    def app(self, *args):
        return self.run(self.wvt, "--config", "wvt.conf", "--no-log-file", "--gpu", "off", *args)

    def recordings(self):
        self.run(self.iqgen, "out.sigmf-data", "--fmt", "ci16")
        self.app("--gen", "pulsed", "-c", "100M", "-r", "10M", "--offset", "0", "--pri", "1m", "--pw", "50u",
                 "--lfm", "up:2M", "--snr", "30", "--gen-duration", "50m", "--gen-sample", "ci16",
                 "--gen-out", "radar")
        self.app("--gen", "cw", "-c", "100M", "-r", "1M", "--offset", "10k", "--linewidth", "1", "--snr", "60",
                 "--gen-duration", "2", "--gen-out", "carrier")
        for name in ("radar", "carrier"):  # the generator adds the date to the name
            for f in list(self.d.glob(f"{name}_*.sigmf-*")):
                f.rename(self.d / f"{name}{f.suffix}")
        make_qpsk(self.d)
        make_frames(self.d)
        make_echo(self.d)

    def shot(self, name, *args, session=None, crop=None, marks=(), size=SIZE):
        """session: {section: {key: value}} to change in a session of the same command."""
        if not self.only or name in self.only:
            self.jobs.append(self.pool.submit(self.take, name, args, session, crop, marks, size))

    def wait(self):
        for j in concurrent.futures.as_completed(self.jobs):
            print(j.result(), flush=True)

    def take(self, name, args, session, crop, marks, size):
        ppm = self.d / f"{name}.ppm"
        head = ["--headless", "--geometry", f"{size[0]}x{size[1]}"]
        if session is not None:
            s = self.d / f"{name}.wvtsession.json"
            s.unlink(missing_ok=True)
            self.app(*head, "--session-out", s.name, *args)
            doc = json.loads(s.read_text())
            merge(doc, session)
            # The File box shows this path: only the name, not the folder of the script.
            doc["recording"]["path"] = Path(doc["recording"]["path"]).name
            doc["recording"].pop("relative_path", None)
            s.write_text(json.dumps(doc))
            args = [s.name]
        self.app(*head, "--screenshot", ppm.name, *args)
        im = Image.open(ppm).convert("RGB")
        self.circles(im, marks)
        if crop:
            im = im.crop(crop)
        out = ROOT / "assets" / "manual" / f"{name}.png"
        # 256 colors: a third of the size, with no difference that you can see.
        im.quantize(256, dither=Image.Dither.NONE).save(out, optimize=True)
        ppm.unlink()
        return (f"{out.relative_to(ROOT)}  {im.width}x{im.height}  {out.stat().st_size // 1024} KB")

    def circles(self, im, marks):
        """Numbered circles, drawn at 4 times the size for smooth edges."""
        for n, (x, y) in enumerate(marks, 1):
            k, r = 4, 13
            c = Image.new("RGBA", (2 * r * k, 2 * r * k), (0, 0, 0, 0))
            dr = ImageDraw.Draw(c)
            dr.ellipse([0, 0, 2 * r * k - 1, 2 * r * k - 1], fill=(16, 18, 22, 255))
            dr.ellipse([2 * k, 2 * k, (2 * r - 2) * k - 1, (2 * r - 2) * k - 1], fill=ACCENT + (255,))
            c = c.resize((2 * r, 2 * r), Image.Resampling.LANCZOS)
            ImageDraw.Draw(c).text((r, r), str(n), fill=(16, 18, 22, 255), font=self.font, anchor="mm")
            im.paste(c, (x - r, y - r), c)


def merge(a, b):
    for k, v in b.items():
        if isinstance(v, dict) and isinstance(a.get(k), dict):
            merge(a[k], v)
        else:
            a[k] = copy.deepcopy(v)


def pictures(s):
    OUT = "out.sigmf-meta"
    BURST = {"markers": {"time": True, "t1_s": 0.499712, "t2_s": 0.560128},
             "analysis": {"open": True, "region": "markers"}}
    BURST_CHAN = ("--chan", "648954:152344")

    # The walkthroughs
    s.shot("walk-explore-1", OUT,
           marks=[(142, 725), (212, 725), (282, 725), (322, 725), (425, 423), (103, 538)])
    s.shot("walk-explore-2", OUT, "--chan", "300k:150k", "--view", "0.5:0.505",
           marks=[(1070, 192), (360, 130), (362, 560), (985, 594)])
    s.shot("walk-explore-3", OUT, "--chan", "300k:150k", "--view", "0.5:0.505",
           session={"markers": {"time": True, "t1_s": 0.50125, "t2_s": 0.50225}},
           marks=[(440, 464), (440, 538), (612, 787)])
    s.shot("walk-audio", OUT, "--chan", "-250k:10k", "--audio", "am", "--volume", "-60",
           marks=[(235, 700), (905, 179), (905, 460), (445, 455), (1040, 565)])
    s.shot("walk-burst-1", OUT, "--analyze", "detect", crop=ANALYSIS)
    s.shot("walk-burst-2", OUT, "--analyze", "detect", "--analyze-opt", "threshold=20", crop=ANALYSIS,
           marks=[(330, 216), (700, 238), (484, 417)])
    s.shot("walk-burst-3", OUT, *BURST_CHAN, session=BURST | {"analysis": {"open": True, "region": "markers", "tab": "symbols"}},
           crop=ANALYSIS,
           marks=[(555, 100), (760, 214), (895, 236), (600, 265), (875, 268)])
    s.shot("walk-burst-4", OUT, *BURST_CHAN, session=BURST | {"analysis": {"open": True, "region": "markers", "tab": "demod"}},
           crop=ANALYSIS,
           marks=[(575, 192), (425, 214), (295, 460), (860, 268)])
    s.shot("walk-pulse-1", "--gen", "pulsed", "-c", "100M", "-r", "10M", "--offset", "0", "--pri", "1m", "--pw", "50u",
           "--lfm", "up:2M", "--snr", "30", size=(1280, 1000), crop=(755, 45, 1265, 885),
           marks=[(880, 157), (1185, 270), (880, 336), (880, 486), (960, 654)])
    s.shot("walk-pulse-2", "radar.sigmf-meta", "--analyze", "pulses", crop=ANALYSIS,
           marks=[(820, 214), (528, 260), (930, 268)])
    s.shot("walk-export", OUT, "--chan", "300k:150k", "--view", "0.9:1.1", "--export-window",
           marks=[(352, 578), (1120, 115), (905, 255), (1200, 405), (935, 430)])
    (s.d / "rules.json").write_text(json.dumps(
        {"detect": {"threshold_db": 20}, "rules": {"freq_hz": {"lo": 100.6e6, "hi": 100.7e6}},
         "attenuation_db": 60}))
    s.shot("walk-suppress", OUT, "--suppress", "rules.json", size=(1280, 900), crop=SUPPRESS,
           marks=[(890, 139), (500, 167), (975, 348), (718, 395), (995, 467)])
    s.shot("walk-live", "--device", "sim", "-c", "100M", "-r", "2.4M", "--live-detect",
           marks=[(1150, 11), (1016, 62), (658, 91), (1060, 380), (1070, 62)])

    # The reference chapters
    s.shot("layout", OUT, "--chan", "300k:150k", "--view", "0.4:0.9",
           marks=[(170, 11), (1110, 37), (775, 87), (640, 130), (900, 166), (480, 230), (480, 390), (1070, 192), (1100, 421), (700, 787)])
    s.shot("identify-view", OUT, "--identify")
    s.shot("points", OUT, "--chan", "650k:80k", "--view", "0.5:0.504",
           session={"points": {"shown": True, "p1": {"plot": "fm", "t_s": 0.5012}, "p2": {"plot": "fm", "t_s": 0.5017}}})
    s.shot("analysis-measure", "qpsk.sigmf-meta", "--analyze", "measure", crop=ANALYSIS)
    s.shot("analysis-spectrum", OUT, "--analyze", "spectrum", "--analyze-opt", "density=1", crop=ANALYSIS)
    s.shot("analysis-histogram", OUT, "--chan", "650k:80k", "--view", "0.502:0.558", "--analyze", "histogram",
           session={"analysis": {"histogram": {"show": "FM"}}}, crop=ANALYSIS)
    s.shot("analysis-constellation", "qpsk.sigmf-meta", "--analyze", "constellation", crop=ANALYSIS)
    s.shot("analysis-correlation", "radar.sigmf-meta", "--analyze", "correlation", crop=ANALYSIS)
    s.shot("analysis-cyclo", "qpsk.sigmf-meta", "--analyze", "cyclo", crop=ANALYSIS)
    s.shot("analysis-qpsk", "qpsk.sigmf-meta", "--analyze", "demod", "--analyze-opt", "mode=qpsk", crop=ANALYSIS)
    s.shot("analysis-raster", "frames.sigmf-meta", "--analyze", "demod", "--analyze-opt", "mode=fsk,bits=raster",
           session={"analysis": {"demod": {"row_bits": 96, "pattern": "0x2dd4"}}}, crop=ANALYSIS)
    s.shot("analysis-phasenoise", "carrier.sigmf-meta", "--chan", "10k:200k", "--analyze", "phasenoise", crop=ANALYSIS)
    s.shot("analysis-rangedoppler", "echo.sigmf-meta", "--analyze", "rangedoppler",
           "--analyze-opt", "range-window=hamming,range-db=45", crop=ANALYSIS)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--wvt", default=ROOT / "build" / "wvt", type=Path)
    p.add_argument("--iqgen", type=Path, help="default: next to wvt")
    p.add_argument("--keep", type=Path, metavar="DIR", help="work in DIR and keep the recordings")
    p.add_argument("names", nargs="*", metavar="NAME", help="make only these pictures")
    a = p.parse_args()
    wvt = a.wvt.resolve()
    iqgen = (a.iqgen or wvt.parent / "iqgen").resolve()
    work = a.keep.resolve() if a.keep else Path(tempfile.mkdtemp(prefix="wvt-manual-"))
    work.mkdir(parents=True, exist_ok=True)
    (ROOT / "assets" / "manual").mkdir(parents=True, exist_ok=True)
    try:
        s = Shots(wvt, iqgen, work, set(a.names))
        s.recordings()
        pictures(s)
        s.wait()
    finally:
        if not a.keep:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
