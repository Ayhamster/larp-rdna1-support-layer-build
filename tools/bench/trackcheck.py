#!/usr/bin/env python3
"""Where a route run's player was (route.rs `track`, LARP_ROUTE_TRACK, 4 lines a second), against its spots.

  tools/bench/trackcheck.py work/bench/cap-<run>/track.csv [work/bench/spots-busy.txt]

One line per phase stretch (spot_ground, spot_settle, spot_hold, spot_walk, ...): its time span, and for a spot's
phases the distance from the spot (x, y) at its start, largest and end. Then every jump: the player moved more than
JUMP metres between two lines (a teleport, a cutscene, the story pulling the player back). A hold whose distance
grows past HOLD_OFF metres was not measured where it says; its frames are of somewhere else."""
import csv
import math
import sys

JUMP = 30.0  # m between two lines (250 ms): more than any run or fall
HOLD_OFF = 15.0  # m from the spot during its hold


def spots(path):
    out = {}
    for line in open(path):
        f = line.split("#")[0].split()
        if len(f) >= 3:
            out[f[0]] = (float(f[1]), float(f[2]))
    return out


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    rows = list(csv.DictReader(open(sys.argv[1])))
    at = spots(sys.argv[2]) if len(sys.argv) > 2 else {}
    bad = 0
    stretch = []

    def flush():
        nonlocal bad
        if not stretch:
            return
        a, b = stretch[0], stretch[-1]
        line = f"{float(a['secs']):8.1f}-{float(b['secs']):7.1f} s  {a['phase']:12} {a['spot']:10}"
        target = at.get(a["spot"])
        if target:
            d = [math.dist(target, (float(r["x"]), float(r["y"]))) for r in stretch if r["x"] != "NaN"]
            if d:
                line += f"  from spot: start {d[0]:7.1f}  max {max(d):7.1f}  end {d[-1]:7.1f} m"
                if a["phase"] == "spot_hold" and max(d) > HOLD_OFF:
                    line += "  <-- HOLD OFF ITS SPOT"
                    bad += 1
        line += f"   at end ({float(b['x']):.0f}, {float(b['y']):.0f}, {float(b['z']):.0f})"
        print(line)
        stretch.clear()

    for r in rows:
        if stretch and (r["phase"], r["spot"]) != (stretch[0]["phase"], stretch[0]["spot"]):
            flush()
        stretch.append(r)
    flush()
    print("\njumps over", JUMP, "m:")
    for p, r in zip(rows, rows[1:]):
        try:
            d = math.dist((float(p["x"]), float(p["y"]), float(p["z"])), (float(r["x"]), float(r["y"]), float(r["z"])))
        except ValueError:
            continue
        if d > JUMP:
            print(f"  {float(r['secs']):8.1f} s  {p['phase']}/{p['spot']} -> {r['phase']}/{r['spot']}  {d:7.0f} m  "
                  f"({float(p['x']):.0f},{float(p['y']):.0f}) -> ({float(r['x']):.0f},{float(r['y']):.0f})")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
