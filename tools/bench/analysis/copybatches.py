#!/usr/bin/env python3
"""copybatches.py RUN: LARP_COPY_STAMPS batch lines per spot (579029b+): the stall while the awaited copies ran,
split into before their batch began on the card and while it ran; each batch's card time. ('sent to begun' is
not trusted: the CPU-to-GPU clock conversion was never verified, it reads 0.)"""
import re, statistics as st, sys
run = sys.argv[1]
pat = re.compile(r"copy queue stamps, the batches \(LARP_COPY_STAMPS\), per frame over (\d+) frames: of the time the copies waited for still ran, ([0-9.]+) ms before their batch began on the card and ([0-9.]+) ms while it ran \((\d+) stretches with no start stamp, ([0-9.]+) ms\); the batches waited for: from (?:sent to begun|their first list's send to its start) on the card ([0-9.]+) ms on average \(longest ([0-9.]+)\), from begun to done ([0-9.]+) ms on average \(longest ([0-9.]+)\), over (\d+) batches")
print(f"{'spot':10} | {'before batch began':>18} {'while it ran':>12} {'no start':>8} | {'batch ran avg':>13} {'longest':>8} | {'batches/frame':>13}")
for spot in ["street", "towers", "overpass", "underpass"]:
    rows = [m.groups() for l in open(f"/tmp/holds-{run}/{spot}.log", errors="replace") if (m := pat.search(l))]
    md = lambda i: st.median(float(r[i]) for r in rows)
    print(f"{spot:10} | {md(1):15.2f} ms {md(2):9.2f} ms {sum(int(r[3]) for r in rows):8} | {md(7):10.3f} ms {max(float(r[8]) for r in rows):8.2f} | {st.median(int(r[9])/int(r[0]) for r in rows):13.1f}   (n={len(rows)})")
