#!/usr/bin/env python3
"""barprobe.py RUN: LARP_FEED_BAR_PROBE lines per spot: CPU time to take announced heap-feed ranges into upload
memory vs straight into card memory over the BAR (1fa4dbf..485b44e). Run 275: BAR +3.2..4.3 ms a frame."""
import re, statistics as st, sys, subprocess
run = sys.argv[1]
print(f"{'spot':10} {'ranges':>7} {'MB':>6} | {'upload ms':>9} {'us/MB':>6} | {'BAR ms':>7} {'us/MB':>6} | {'BAR-upl ms':>10}")
for spot in ["street","towers","overpass","underpass"]:
    rows=[]
    for l in open(f"/tmp/holds-{run}/{spot}.log",errors="replace"):
        m=re.search(r"BAR probe per frame: ([0-9.]+) ranges, ([0-9.]+) MB; taken into upload memory ([0-9.]+) ms \(([0-9]+) us/MB\), into card memory over the BAR ([0-9.]+) ms \(([0-9]+) us/MB\)",l)
        if m: rows.append([float(x) for x in m.groups()])
    med=[st.median(r[i] for r in rows) for i in range(6)]
    print(f"{spot:10} {med[0]:7.0f} {med[1]:6.1f} | {med[2]:9.2f} {med[3]:6.0f} | {med[4]:7.2f} {med[5]:6.0f} | {med[4]-med[2]:+10.2f}   (n={len(rows)}, BAR ms range {min(r[4] for r in rows):.1f}-{max(r[4] for r in rows):.1f})")
