#!/usr/bin/env python3
"""copyshape.py RUN: the copy queue's copies by place and size and its busy time seen from the PC (33f0417,
diagnostics build), per spot, with the graphics queue's copy-queue wait. NOTE: 'busy seen from the PC' is not the
copies' card time (it includes sharing the GPU); use copystamps.py / copybatchfit.py for that."""
import re, statistics as st, sys
sys.path.insert(0, "/home/carl/git/larp/src/tools/bench")
import cardtimes as ct
KEY = "between lists: a submission sent and not begun, behind a wait for the copy queue"
run = sys.argv[1]
print(f"{'spot':10} {'copies':>7} {'adj':>5} {'<=256':>6} {'<=4K':>6} {'else':>5} | {'<=64B':>6} {'<=256B':>6} {'<=4K':>6} {'>4K':>5} | {'cq busy':>7} {'us/copy':>7} | {'gfx wait':>8} {'frame':>6}")
for spot in ["street", "towers", "overpass", "underpass"]:
    shapes, waits, frames = [], [], []
    for l in open(f"/tmp/holds-{run}/{spot}.log", errors="replace"):
        if "copies per frame by place" in l:
            v = [float(x) for x in re.findall(r"(?:after it|4 KiB|elsewhere|64 bytes|256|more|same buffer) ([0-9.]+)", l)]
            busy = float(re.search(r"busy \(seen from the PC\) ([0-9.]+)", l).group(1))
            shapes.append(v[:8] + [busy])
        elif "the card's time by what ran" in l:
            (g, c), e = ct.parse(l); waits.append(e.get(KEY, 0))
        m = re.search(r"([0-9.]+) ms/frame \(", l)
        if m and "larp_gpu::host" in l: frames.append(float(m.group(1)))
    med = [st.median(s[i] for s in shapes) for i in range(9)]
    total = sum(med[0:4])
    print(f"{spot:10} {total:7.0f} {med[0]:5.0f} {med[1]:6.0f} {med[2]:6.0f} {med[3]:5.0f} | {med[4]:6.0f} {med[5]:6.0f} {med[6]:6.0f} {med[7]:5.0f} | {med[8]:7.1f} {1000*med[8]/total:7.2f} | {st.median(waits):8.1f} {st.median(frames) if frames else 0:6.1f}")
