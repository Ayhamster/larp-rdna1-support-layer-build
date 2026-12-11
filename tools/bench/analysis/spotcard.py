#!/usr/bin/env python3
"""spotcard.py RUN: card time per spot from LARP_CARD_TIMES windows (needs holdslice.sh RUN): busy, mesh,
draws, compute, idle between lists and the part of it "behind a wait for the copy queue", means over clean windows
(a window whose idle is 30%+ over the hold's median is dropped: an RGP capture or a Sunshine stream in it)."""
import sys, statistics as st
run = sys.argv[1]
sys.path.insert(0, "/home/carl/git/larp/src/tools/bench")
import cardtimes as ct
print(f"{'spot':10} {'win':>3} {'busy':>6} {'mesh':>6} {'draws':>6} {'comp':>6} {'idle':>6} {'copyq':>6}")
for spot, skip in [("street", 0), ("towers", 0), ("overpass", 0), ("underpass", 0)]:
    rows = []
    for l in open(f"/tmp/holds-{run}/{spot}.log", errors="replace"):
        if "the card's time by what ran" not in l: continue
        (g, c), e = ct.parse(l)
        idle = e.get("between lists", 0)
        rows.append((g, idle, e))
    base = st.median(r[1] for r in rows)
    clean = [r for r in rows if r[1] <= base * 1.3]  # drop windows whose idle is 30%+ over the hold's median (RGP, stream)
    f = lambda key: st.mean(sum(v for k, v in r[2].items() if key(k)) for r in clean)
    print(f"{spot:10} {len(clean):>3} {st.mean(r[0] for r in clean):6.1f} {f(lambda k: k.startswith('mesh ')):6.1f} "
          f"{f(lambda k: k.startswith('draws')):6.1f} {f(lambda k: k.startswith('compute ')):6.1f} {st.mean(r[1] for r in clean):6.1f} "
          f"{f(lambda k: k == 'between lists: a submission sent and not begun, behind a wait for the copy queue'):6.1f}  (of {len(rows)} windows)")
