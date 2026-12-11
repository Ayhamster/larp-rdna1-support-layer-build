#!/usr/bin/env python3
"""copystamps.py RUN: LARP_COPY_STAMPS lines per spot (a5b9c22+): of the time each host queue stood sent behind a
wait for the copy queue, the part while the awaited copies still ran on the card and the part after; and how long
after the copies were done the submission began. Hardware timestamps on both queues (one counter, checked)."""
import re, statistics as st, sys
run = sys.argv[1]
pat = re.compile(r"copy queue stamps(?P<tag> \(compute queue\))? \(LARP_COPY_STAMPS\), per frame over (?P<fr>\d+) frames: .*?, (?P<run>[0-9.]+) ms while the copies waited for still ran on the card \((?P<rn>\d+) stretches, longest (?P<long>[0-9.]+) ms\) and (?P<done>[0-9.]+) ms after they were done \((?P<dn>\d+) stretches\); (?P<un>[0-9.]+) ms in (?P<unn>\d+) stretches with no stamp; .*?under 50 us (?P<a>\d+) \((?P<am>[0-9.]+) ms\), under 200 us (?P<b>\d+) \((?P<bm>[0-9.]+) ms\), under 1 ms (?P<c>\d+) \((?P<cm>[0-9.]+) ms\), later (?P<d>\d+) \((?P<dm>[0-9.]+) ms\), copies done after it began \(clocks off\) (?P<off>\d+); signals not stamped (?P<sk>\d+)")
fpat = re.compile(r"([0-9.]+) ms/frame \(")
for tagwant in ["", " (compute queue)"]:
    print("graphics queue" if not tagwant else "host compute queue")
    print(f"{'spot':10} {'frame':>6} | {'copies running':>14} {'after done':>10} {'no stamp':>8} | began after copies done: {'<50us':>6} {'<200us':>6} {'<1ms':>6} {'later':>6} | {'off':>3} {'skip':>4} {'longest':>7}")
    for spot in ["street", "towers", "overpass", "underpass"]:
        rows, frames = [], []
        for l in open(f"/tmp/holds-{run}/{spot}.log", errors="replace"):
            m = pat.search(l)
            if m and (m.group("tag") or "") == tagwant: rows.append(m.groupdict())
            f = fpat.search(l)
            if f and "larp_gpu::host" in l: frames.append(float(f.group(1)))
        if not rows: print(f"{spot:10} -"); continue
        md = lambda k: st.median(float(r[k]) for r in rows)
        tot = lambda k: sum(int(r[k]) for r in rows)
        print(f"{spot:10} {st.median(frames) if frames else 0:6.1f} | {md('run'):11.2f} ms {md('done'):7.2f} ms {md('un'):5.2f} ms | {'':24} {md('am'):6.2f} {md('bm'):6.2f} {md('cm'):6.2f} {md('dm'):6.2f} | {tot('off'):3} {tot('sk'):4} {max(float(r['long']) for r in rows):7.2f}   (n={len(rows)}, stretches {tot('rn')}+{tot('dn')})")
