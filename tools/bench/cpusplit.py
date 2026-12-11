#!/usr/bin/env python3
"""Where a Tracy capture's frames wait, CPU side: for each capture base (work/profiles/tracy-run<N>[-<spot>],
exported by bench.py: <base>.frames.csv and <base>.events.csv), one row of
  frame ms and GPU busy ms (medians, frames.csv), the gap between them (median, p90), the share of frames with the
  GPU at least 90% busy;
  host lists submitted a frame and the submission's per-list steps (copies, refreshes, fills), its own work, its
  wait for fewer than 256 lists in the air, and the lists' resets at landing (ms a frame, events.csv zones);
  the busiest thread recording the title's lists and all of them together (ms a frame, "title records phase" zones).

  tools/bench/cpusplit.py work/profiles/tracy-run262-overpass work/profiles/tracy-run263-overpass

A frame is a row of frames.csv; zone times are summed and divided by that count. Zones nest, so the submission
rows overlap ("submission" holds the steps). Big gaps with low GPU busy mean the CPU or the submission path holds
the frame; see docs/research/perf-plan.md (Progress 2026-12-09)."""
import csv
import collections
import statistics as st
import sys
from pathlib import Path

ZONES = {
    "steps of a list": "steps",
    "submission": "submission",
    "execute_late: the wait under 256 lists": "wait<256",
    "land: lists reset": "resets",
    "the title's ExecuteCommandLists": "ECL",
}


def row(base: Path) -> str:
    frames = list(csv.DictReader(open(base.with_suffix(".frames.csv"))))
    f = [float(r["frame_ms"]) for r in frames]
    g = [float(r["gpu_busy_ms"]) for r in frames]
    gap = sorted(a - b for a, b in zip(f, g))
    busy = sum(1 for a, b in zip(f, g) if a > 0 and b / a >= 0.9) / len(f)
    n = len(f)
    tot = collections.Counter()
    lists = 0
    rec = collections.Counter()
    rd = csv.reader(open(base.with_suffix(".events.csv")))
    next(rd)
    for r in rd:
        # name may hold commas: the last six columns are fixed
        name = ",".join(r[:-6])
        try:
            ex = int(r[-3])
        except ValueError:
            continue
        if name in ZONES:
            tot[ZONES[name]] += ex
            lists += name == "steps of a list"
        elif name.startswith("title records phase"):
            rec[r[-2]] += ex
    ms = lambda k: tot[k] / n / 1e6
    return (f"{base.name:28} frame {st.median(f):6.1f}  gpu {st.median(g):6.1f}  gap {st.median(gap):5.1f} "
            f"(p90 {gap[int(.9 * len(gap))]:5.1f})  gpu>=90% {busy * 100:3.0f}% | lists {lists / n:4.0f}  "
            f"steps {ms('steps'):5.1f} ({tot['steps'] / max(lists, 1) / 1e3:4.1f} us/list)  submission {ms('submission'):5.1f}  "
            f"wait<256 {ms('wait<256'):5.1f}  resets {ms('resets'):5.1f} | recording busiest "
            f"{max(rec.values(), default=0) / n / 1e6:5.1f}  all {sum(rec.values()) / n / 1e6:6.1f}")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for a in sys.argv[1:]:
        print(row(Path(a)))
