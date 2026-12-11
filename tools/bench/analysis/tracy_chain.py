#!/usr/bin/env python3
"""tracy_chain.py BASE SUBMITTER_THREAD FENCE_THREAD: per GPU idle gap, ms from the GPU going idle until the fence
thread's 'wait: the card (a fence)' ends, the submitter's 'wait: the line of flights' ends, its next 'submission'
starts, and the GPU resumes."""
"""For each GPU idle gap (>=0.1 ms) in a Tracy export: from the GPU going idle, how long until
thread 1's fence wait ends (the CPU learns of a landing), thread 17's line-of-flights wait ends,
thread 17's next 'submission' zone starts, and the GPU resumes. Times in ms, gap-weighted medians."""
import csv, sys, bisect, statistics as st
base = sys.argv[1]; MIN_GAP = 100_000
SUB, FEN = (sys.argv[2], sys.argv[3]) if len(sys.argv) > 3 else ("17", "1")
iv = []
with open(base + ".gpu.csv") as f:
    for r in csv.reader(f):
        if r[0] == "name" or len(r) < 4 or not r[2] or not r[3]: continue
        s = int(r[2]); iv.append((s, s + int(r[3])))
iv.sort(); busy = []
for s, e in iv:
    if busy and s <= busy[-1][1]: busy[-1][1] = max(busy[-1][1], e)
    else: busy.append([s, e])
gaps = [(a[1], b[0]) for a, b in zip(busy, busy[1:]) if b[0] - a[1] >= MIN_GAP]
want = {(FEN, "wait: the card (a fence)"): "fence", (SUB, "wait: the line of flights"): "line",
        (SUB, "submission"): "sub"}
ends = {"fence": [], "line": []}; starts = {"sub": [], "fence": [], "line": []}
with open(base + ".events.csv") as f:
    for r in csv.DictReader(f):
        k = want.get((r["thread"], r["name"]))
        if k and r["exec_time_ns"]:
            s = int(r["ns_since_start"]); e = s + int(r["exec_time_ns"])
            starts[k].append(s)
            if k in ends: ends[k].append(e)
for v in list(ends.values()) + list(starts.values()): v.sort()
def first_after(lst, t):
    i = bisect.bisect_left(lst, t); return lst[i] if i < len(lst) else None
rows = []
for a, b in gaps:
    fe = first_after(ends["fence"], a); le = first_after(ends["line"], a)
    su = first_after(starts["sub"], le) if le else None
    # was thread 1 already waiting on the fence when the GPU went idle?
    i = bisect.bisect_right(starts["fence"], a) - 1
    rows.append(dict(gap=(b - a) / 1e6, fence=(fe - a) / 1e6 if fe else None, line=(le - a) / 1e6 if le else None,
                     sub=(su - a) / 1e6 if su else None))
def med(k, cond=lambda r: True):
    v = [r[k] for r in rows if r[k] is not None and cond(r)]
    return st.median(v) if v else float("nan")
big = lambda r: r["gap"] >= 1.0
print(f"{len(rows)} gaps, {sum(r['gap'] for r in rows):.0f} ms; {sum(big(r) for r in rows)} of >=1 ms holding "
      f"{sum(r['gap'] for r in rows if big(r)):.0f} ms")
for label, cond in [("all gaps", lambda r: True), ("gaps >= 1 ms", big)]:
    print(f"{label:13}: median gap {med('gap', cond):6.2f} | after GPU idle: fence wait ends {med('fence', cond):6.2f}, "
          f"line wait ends {med('line', cond):6.2f}, next submission starts {med('sub', cond):6.2f}")
print("share of big gaps where the fence wait ended only after the GPU had resumed:",
      f"{sum(1 for r in rows if big(r) and r['fence'] and r['fence'] > r['gap'])}/{sum(big(r) for r in rows)}")
print("share of big gaps where the next submission started after the GPU resumed:",
      f"{sum(1 for r in rows if big(r) and r['sub'] and r['sub'] > r['gap'])}/{sum(big(r) for r in rows)}")
