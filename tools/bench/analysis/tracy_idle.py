#!/usr/bin/env python3
"""tracy_idle.py BASE THREADS: GPU idle gaps in a Tracy export (work/profiles/tracy-run<N>-<spot>.{gpu,events}.csv,
BASE without the suffix) and the innermost CPU zone open on each of THREADS (comma list, Tracy thread numbers,
which differ per capture: find them by zone name, e.g. the thread with 'wait: the line of flights' is the
submitter), sampled every 50 us inside the gaps."""
"""GPU idle gaps in a Tracy export (gpu.csv zones, unioned) and, sampled every 50 us inside them,
the innermost CPU zone open on chosen threads."""
import csv, sys, collections, heapq
base = sys.argv[1]; threads = sys.argv[2].split(","); STEP = 50_000; MIN_GAP = 100_000
iv = []
with open(base + ".gpu.csv") as f:
    for r in csv.reader(f):
        if r[0] == "name" or len(r) < 4 or not r[2] or not r[3]: continue
        s = int(r[2]); iv.append((s, s + int(r[3])))
iv.sort()
busy = []
for s, e in iv:
    if busy and s <= busy[-1][1]: busy[-1][1] = max(busy[-1][1], e)
    else: busy.append([s, e])
span = busy[-1][1] - busy[0][0]; tot = sum(e - s for s, e in busy)
gaps = [(a[1], b[0]) for a, b in zip(busy, busy[1:]) if b[0] - a[1] >= MIN_GAP]
small = sum(b[0] - a[1] for a, b in zip(busy, busy[1:]) if b[0] - a[1] < MIN_GAP)
print(f"GPU busy {tot/1e9:.2f} s of {span/1e9:.2f} s ({100*tot/span:.0f}%); gaps >=0.1 ms: {len(gaps)}, "
      f"{sum(b-a for a,b in gaps)/1e9:.2f} s; smaller gaps {small/1e9:.2f} s")
samples = sorted(t for a, b in gaps for t in range(a, b, STEP))
zones = collections.defaultdict(list)
with open(base + ".events.csv") as f:
    for r in csv.DictReader(f):
        if r["thread"] in threads and r["exec_time_ns"] and int(r["exec_time_ns"]) < 5_000_000_000:
            s = int(r["ns_since_start"]); zones[r["thread"]].append((s, s + int(r["exec_time_ns"]), r["name"]))
for th in threads:
    z = sorted(zones[th]); i = 0; act = []; cnt = collections.Counter()
    for t in samples:
        while i < len(z) and z[i][0] <= t:
            heapq.heappush(act, (z[i][1] - z[i][0], z[i][1], z[i][2])); i += 1
        live = [x for x in act if x[1] >= t]
        act = live; heapq.heapify(act)
        cnt[min(live)[2] if live else "(no zone)"] += 1
    n = len(samples)
    print(f"\nthread {th}: innermost zone during GPU idle ({n} samples = {n*STEP/1e9:.2f} s)")
    for name, k in cnt.most_common(10):
        print(f"  {100*k/n:5.1f}%  {name}")
