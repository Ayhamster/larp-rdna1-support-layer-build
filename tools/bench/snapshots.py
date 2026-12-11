#!/usr/bin/env python3
"""Turns the screenshot layer's frames (work/snapshots/<run>/*.ppm) into 960x540 JPEGs and
records each frame's mean luminance in luma.csv.

    snapshots.py watch            convert finished frames every 60 s (the larp-snapshots unit)
    snapshots.py summary [DIR]    per snapshot dir: frames, median luma, dark frames (luma < 0.06)

A frame counts as finished once its file is 30 s old (the layer writes it in place)."""
import csv, statistics, sys, time
from pathlib import Path
from PIL import Image

ROOT = Path(__file__).resolve().parents[3] / "work" / "snapshots"
DARK = 0.06


def convert_once():
    for ppm in sorted(ROOT.glob("*/*.ppm")):
        if time.time() - ppm.stat().st_mtime < 30:
            continue
        try:
            im = Image.open(ppm).convert("RGB")
        except Exception:
            continue
        small = im.resize((960, 540))
        luma = sum(small.convert("L").getdata()) / (960 * 540 * 255)
        small.save(ppm.with_suffix(".jpg"), quality=85)
        with open(ppm.parent / "luma.csv", "a", newline="") as f:
            csv.writer(f).writerow([ppm.stem, f"{luma:.4f}"])
        ppm.unlink()


def summary(dirs):
    for d in dirs:
        rows = []
        if (d / "luma.csv").exists():
            rows = [float(r[1]) for r in csv.reader(open(d / "luma.csv"))]
        if not rows:
            print(f"{d.name}: no frames")
            continue
        dark = sum(r < DARK for r in rows)
        print(f"{d.name}: frames={len(rows)} median_luma={statistics.median(rows):.3f} "
              f"dark={dark} ({100 * dark // len(rows)}%) min={min(rows):.3f} max={max(rows):.3f}")


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else "summary"
    if cmd == "watch":
        while True:
            convert_once()
            time.sleep(60)
    elif cmd == "summary":
        dirs = [Path(a) for a in sys.argv[2:]] or sorted(p for p in ROOT.glob("*") if p.is_dir())
        summary(dirs)
