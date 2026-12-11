#!/usr/bin/env python3
"""tracy_trigger.py BASE: for GPU idle gaps >= 1 ms, which CPU zones (any thread) end in the 0.3 ms before the GPU
resumes, against the same window mid-gap (a zone that releases the GPU would stand out; none did in run 271)."""
"""For GPU idle gaps >= 1 ms: which CPU zones (any thread) end within W before the GPU resumes,
against a baseline of the same window placed mid-gap; also which zones end within W after the GPU went idle."""
import csv, sys, bisect, collections
base = sys.argv[1]; W = 300_000
iv = []
with open(base + ".gpu.csv") as f:
    for r in csv.reader(f):
        if r[0] == "name" or len(r) < 4 or not r[2] or not r[3]: continue
        s = int(r[2]); iv.append((s, s + int(r[3])))
iv.sort(); busy = []
for s, e in iv:
    if busy and s <= busy[-1][1]: busy[-1][1] = max(busy[-1][1], e)
    else: busy.append([s, e])
gaps = [(a[1], b[0]) for a, b in zip(busy, busy[1:]) if b[0] - a[1] >= 1_000_000]
ends = []; bad = 0
skip = ("title records", "dstorage", "idle", "host call", "steps of a list")
with open(base + ".events.csv") as f:
    for r in csv.DictReader(f):
        if not r["exec_time_ns"] or r["name"].startswith(skip): continue
        try:
            d = int(r["exec_time_ns"]); s = int(r["ns_since_start"])
        except ValueError:
            bad += 1; continue
        if d > 5_000_000_000: continue
        ends.append((s + d, r["name"], r["thread"]))
ends.sort(); et = [e[0] for e in ends]
def zones_in(a, b):
    i, j = bisect.bisect_left(et, a), bisect.bisect_right(et, b)
    return {(ends[k][1], ends[k][2]) for k in range(i, j)}
before, mid, after = collections.Counter(), collections.Counter(), collections.Counter()
for a, b in gaps:
    for z in zones_in(b - W, b): before[z] += 1
    m = (a + b) // 2
    for z in zones_in(m - W // 2, m + W // 2): mid[z] += 1
    for z in zones_in(a, a + W): after[z] += 1
n = len(gaps); print(f"{n} gaps >= 1 ms; unparsed zone rows skipped: {bad}")
print("zones ending in the 0.3 ms before the GPU resumes (share of gaps; same-width window mid-gap):")
for (name, th), k in before.most_common(12):
    print(f"  {100*k/n:5.1f}%  (mid {100*mid[(name, th)]/n:5.1f}%)  t{th:>3}  {name}")
print("zones ending in the 0.3 ms after the GPU went idle:")
for (name, th), k in after.most_common(8):
    print(f"  {100*k/n:5.1f}%  t{th:>3}  {name}")
