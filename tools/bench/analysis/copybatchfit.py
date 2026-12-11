#!/usr/bin/env python3
"""copybatchfit.py RUN CSV: the LARP_COPY_BATCHES file (a4b186d+) of a run, batches assigned to holds through the
log's clock lines, each batch's card time fitted against copies, MB, runs, lists and jumps; then per-frame totals.
Run 278 (PCIe 3.0 x8): ~157 us/MB, R2 0.84; run 279 (link forced to 2.5 GT/s): 681 us/MB, R2 0.98."""
import csv, re, sys, datetime as dt
import numpy as np
run, path = sys.argv[1], sys.argv[2]
def wall(s): return dt.datetime.fromisoformat(s.rstrip("Z")).timestamp()
cal = []
for l in open(f"/tmp/holds-{run}/all.log", errors="replace"):
    m = re.search(r"copy_ticks=(\d+)", l)
    if m: cal.append((int(m.group(1)) / 1e8, wall(l[:27].strip())))
cal = np.array(cal); A = np.vstack([cal[:, 0], np.ones(len(cal))]).T
k, c0 = np.linalg.lstsq(A, cal[:, 1], rcond=None)[0]
resid = cal[:, 1] - (k * cal[:, 0] + c0)
print(f"clock map: {len(cal)} points, slope {k:.6f}, residual max {1e3*abs(resid).max():.2f} ms")
holds = {}
for l in open(f"/tmp/holds-{run}/marks"):
    t, kind, spot = l.split()
    holds.setdefault(spot, []).append(wall(t))
rows = list(csv.DictReader(open(path)))
B = np.array([[int(r[x]) for x in ("copies", "bytes", "runs", "lists", "elsewhere", "began", "done")] for r in rows], dtype=float)
when = k * (B[:, 5] / 1e8) + c0
ex = (B[:, 6] - B[:, 5]) / 100.0  # us
def fit(sel, label):
    X = B[sel]; y = ex[sel]
    print(f"\n== {label}: {sel.sum()} batches; run time us median {np.median(y):.0f}, p90 {np.percentile(y,90):.0f}, sum {y.sum()/1e3:.0f} ms")
    print(f"   per batch median: copies {np.median(X[:,0]):.0f}, KB {np.median(X[:,1])/1024:.0f}, runs {np.median(X[:,2]):.0f}, lists {np.median(X[:,3]):.0f}, elsewhere {np.median(X[:,4]):.0f}")
    names = ["copies", "MB", "runs", "lists", "elsewhere"]
    cols = [X[:, 0], X[:, 1] / 1e6, X[:, 2], X[:, 3], X[:, 4]]
    C = np.corrcoef(np.vstack(cols + [y]))
    print("   correlation with run time: " + ", ".join(f"{n} {C[i,-1]:.2f}" for i, n in enumerate(names)))
    print("   correlations among: copies-runs %.2f copies-MB %.2f copies-elsewhere %.2f runs-elsewhere %.2f runs-lists %.2f" % (C[0,2], C[0,1], C[0,4], C[2,4], C[2,3]))
    for use in [[0], [1], [2], [4], [0, 1], [0, 2], [0, 1, 2], [0, 1, 2, 4], [0, 1, 2, 3, 4]]:
        Xm = np.column_stack([cols[i] for i in use] + [np.ones(len(y))])
        coef = np.linalg.lstsq(Xm, y, rcond=None)[0]; p = Xm @ coef
        r2 = 1 - ((y - p) ** 2).sum() / ((y - y.mean()) ** 2).sum()
        print(f"   R2 {r2:.3f}  us = " + " + ".join(f"{coef[j]:.3g}*{names[i]}" for j, i in enumerate(use)) + f" + {coef[-1]:.3g}")
alls = np.zeros(len(ex), bool)
for spot, (a, b) in holds.items():
    sel = (when >= a) & (when <= b); alls |= sel
    fit(sel, spot)
fit(alls, "all four holds")

print("\nper-frame totals from the batch rows, against the log's own counters")
fr = {}
for spot in holds:
    n = 0; frames = 0
    for l in open(f"/tmp/holds-{run}/{spot}.log", errors="replace"):
        m = re.search(r"per frame over (\d+) frames", l)
        if m and "the card's time by what ran" in l: frames += int(m.group(1))
        m2 = re.search(r"copies per frame by place: right after the copy before into the same buffer ([0-9.]+), within 256 bytes after it ([0-9.]+), within 4 KiB ([0-9.]+), elsewhere ([0-9.]+)", l)
        if m2: n += 1
    a, b = holds[spot]; sel = (when >= a) & (when <= b)
    secs = b - a
    print(f"  {spot:10} frames {frames:5}  ({secs:.0f} s)  batches/frame {sel.sum()/max(frames,1):.1f}  copies/frame {B[sel,0].sum()/max(frames,1):.0f}  MB/frame {B[sel,1].sum()/1e6/max(frames,1):.1f}  runs/frame {B[sel,2].sum()/max(frames,1):.0f}  GPU ms/frame {ex[sel].sum()/1e3/max(frames,1):.1f}")
