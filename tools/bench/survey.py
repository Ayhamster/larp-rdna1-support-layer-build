#!/usr/bin/env python3
"""Rank a spots route's places by load: per spot, the frame lines larp logged while it was held.

    survey.py RUN [--top 30]

For each spot that reached `hold`, the frame lines (larp_gpu::host "N fps, ... N draws/frame") whose time
falls from its hold's start to the next spot event: frame rate, draws a frame, card busy. Busy places
have many draws (traffic, people, buildings); the heaviest are the spots worth measuring."""
import argparse, datetime, json, re, sqlite3, statistics
from pathlib import Path

DB = Path(__file__).resolve().parents[3] / "work/bench/bench.db"
FRAME = re.compile(r"^(\S+Z)\s+INFO larp_gpu::host: ([\d.]+) fps, ([\d.]+) ms/frame .*?([\d.]+) ms on the GPU.*?(\d+) draws/frame")


def stamp(s):
    return datetime.datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run", type=int)
    ap.add_argument("--top", type=int, default=30)
    a = ap.parse_args()
    c = sqlite3.connect(DB)
    started, log = c.execute("select started, log from runs where id=?", (a.run,)).fetchone()
    events = [(started + t, d) for t, d in c.execute(
        "select t, detail from phases where run_id=? and phase='spot' order by t", (a.run,))]
    frames = []
    for line in open(log, errors="replace"):
        line = re.sub(r"\x1b\[[0-9;]*m", "", line)
        m = FRAME.match(line)
        if m:
            frames.append((stamp(m.group(1)), float(m.group(2)), float(m.group(4)), int(m.group(5))))
    rows = []
    for i, (t, d) in enumerate(events):
        name, stage = d.split()[:2]
        if stage != "hold":
            continue
        end = events[i + 1][0] if i + 1 < len(events) else t + 60
        got = [f for f in frames if t <= f[0] <= end + 2]
        if not got:
            continue
        rows.append((statistics.mean(f[3] for f in got), statistics.mean(f[1] for f in got),
                     statistics.mean(f[2] for f in got), len(got), name))
    skipped = sum(1 for _, d in events if " no_ground " in f" {d} ")
    print(f"run {a.run}: {len(rows)} spots held, {skipped} without ground")
    print(f"{'draws':>7} {'fps':>6} {'gpu ms':>7} {'n':>2}  spot")
    for r in sorted(rows, reverse=True)[:a.top]:
        print(f"{r[0]:7.0f} {r[1]:6.1f} {r[2]:7.1f} {r[3]:2}  {r[4]}")


if __name__ == "__main__":
    main()
