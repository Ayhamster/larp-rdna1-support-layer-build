#!/usr/bin/env python3
"""The card's time by kind, from a larp log with LARP_CARD_TIMES=1.

    cardtimes.py LOG [--last N] [--top 25]

Reads the last N "the card's time by what ran" lines (each a window of frames), averages them, and
sums every entry into groups: mesh (emulated mesh draws), draws (by their last stage), compute,
layer (larp's own work), between lists (the card idle or waiting). Prints the groups and the
heaviest single entries, ms per frame."""
import argparse, collections, re

ENTRY = re.compile(r"(?:^|; )([^;]+?) (\d+\.\d+) \((\d+\.\d+), (\d+\.\d+)\)")


def parse(line):
    head, _, rest = line.partition("the heaviest as ms a frame (stretches a frame, the longest stretch in ms): ")
    total = re.search(r"graphics queue (\d+\.\d+) ms in (\d+) kinds, compute queue (\d+\.\d+) ms", head)
    out = {}
    for m in ENTRY.finditer(rest):
        out[m.group(1).strip()] = float(m.group(2))
    return (float(total.group(1)), float(total.group(3))) if total else (0, 0), out


def group(name):
    if name.startswith("mesh "):
        return "mesh (emulated)"
    if name.startswith("draws: "):
        return "draws (non-mesh)"
    if name == "draws":
        return "draws (unattributed)"
    if name.startswith("compute "):
        return "compute"
    if name.startswith("layer: "):
        return "layer: " + name[7:].split(" (")[0][:40]
    if name.startswith("between lists"):
        return "between lists (idle/waits)" if name == "between lists" or name.startswith("between lists (") else None
    return "other: " + name[:40]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("log")
    ap.add_argument("--last", type=int, default=3)
    ap.add_argument("--top", type=int, default=25)
    a = ap.parse_args()
    lines = [re.sub(r"\x1b\[[0-9;]*m", "", l) for l in open(a.log, errors="replace")
             if "the card's time by what ran" in l]
    if not lines:
        raise SystemExit("no LARP_CARD_TIMES lines")
    lines = lines[-a.last:]
    sums, gfx, comp = collections.Counter(), 0, 0
    for l in lines:
        (g, c), entries = parse(l)
        gfx += g / len(lines)
        comp += c / len(lines)
        for k, v in entries.items():
            sums[k] += v / len(lines)
    groups = collections.Counter()
    for k, v in sums.items():
        g = group(k)
        if g:
            groups[g] += v
    listed = sum(v for k, v in sums.items() if group(k) and not group(k).startswith("between"))
    print(f"{len(lines)} windows; graphics queue {gfx:.2f} ms/frame, compute queue {comp:.2f}; "
          f"entries listed {listed:.2f} ms (the rest is the long tail the log leaves out)")
    for g, v in groups.most_common():
        print(f"  {v:7.2f} ms  {100 * v / gfx if gfx else 0:5.1f}%  {g}")
    print(f"top {a.top}:")
    for k, v in sums.most_common(a.top):
        print(f"  {v:7.3f} ms  {k}")


if __name__ == "__main__":
    main()
