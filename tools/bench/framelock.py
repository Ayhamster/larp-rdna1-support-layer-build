#!/usr/bin/env python3
"""Locks a replay script's `c<seconds>` steps to the game's frames (`cf<frames>`).

    framelock.py <script> [--frames <tracy-runN.frames.csv>] [--only mouse] > <out>

A step's frame is the `# cf<frames>` its line notes (a recording made since larp noted them),
else, with --frames, how many frames a reference replay had presented by the step's second
(the frames CSV of tools/bench/framereport.py: a row a frame, `c_s` its second after the anchor).
A replay of the output gives every step at the same frame as that recording or run did, whatever
the frames take. --only mouse locks only mouse and wheel steps; the others keep their seconds.
Each locked line keeps its second as `# c<seconds>` (bench.py's replay length reads it)."""
import argparse
import bisect
import csv
import re
import sys

ap = argparse.ArgumentParser()
ap.add_argument("script")
ap.add_argument("--frames")
ap.add_argument("--only", choices=["mouse"])
a = ap.parse_args()

seconds = []
if a.frames:
    seconds = sorted(float(r["c_s"]) for r in csv.DictReader(open(a.frames)) if float(r["c_s"]) >= 0)

out = [f"# locked to frames by framelock.py from {a.script}"
       + (f" and {a.frames}" if a.frames else "") + (" (mouse only)" if a.only else "")]
locked = kept = 0
for line in open(a.script).read().splitlines():
    body, _, note = line.partition("#")
    words = body.split()
    if not words or not re.fullmatch(r"c\d+(\.\d+)?", words[0]):
        out.append(line)
        continue
    if a.only == "mouse" and words[1] not in ("mouse", "wheel"):
        out.append(line)
        kept += 1
        continue
    t = float(words[0][1:])
    m = re.search(r"\bcf(\d+)\b", note)
    if m:
        frame = int(m.group(1))
    elif seconds:
        frame = bisect.bisect_right(seconds, t)
    else:
        sys.exit(f"framelock: `{line}` notes no frame; give --frames")
    out.append(f"cf{frame} {' '.join(words[1:])} # {words[0]}")
    locked += 1
print("\n".join(out))
print(f"framelock: {locked} steps locked to frames, {kept} kept on seconds", file=sys.stderr)
