#!/usr/bin/env python3
"""rgp_queues.py FILE.rgp: the queue timing table of a RADV RGP trace, without the RGP GUI: per queue family the
command buffers' GPU start/end, CPU submit times mapped onto the GPU clock, graphics idle gaps split into 'waiting
for the CPU' and 'submitted and held', and the semaphores held submits waited on.
CAUTION (runs 259/262 vs 276): a traced frame runs ~2x slower, which changes cross-queue timing; do not use RGP
frames to judge whether one queue stalls another. Use LARP_COPY_STAMPS (copystamps.py) for that."""
import struct, sys, json, collections, subprocess, os, tempfile
NAME = 256

def parse(path):
    """Queue info, queue events and clock calibration of an RGP file (RADV, ac_rgp.c layouts, Mesa 26.3.1)."""
    data = open(path, "rb").read()
    magic, vmaj, vmin, flags, chunk_off = struct.unpack_from("<IIIIi", data, 0)
    off = chunk_off; freq = None; queues = []; events = []; cal = None
    while off + 16 <= len(data):
        typ = data[off]
        size = struct.unpack_from("<i", data, off + 8)[0]
        if typ == 0:  # ASIC info: gpu_timestamp_frequency after the name and four floats
            o = off + 16 + 8 + 16 + 22 * 4 + 8 + 16 + NAME + 16
            freq = struct.unpack_from("<Q", data, (o + 7) // 8 * 8)[0]
        if typ == 5:  # queue event timings
            qic, qis, qec, qes = struct.unpack_from("<IIII", data, off + 16)
            o = off + 32
            for i in range(qic):
                qid, qctx, hw, _ = struct.unpack_from("<QQII", data, o); o += 24
                queues.append((qid, qctx, hw & 0xff, (hw >> 8) & 0xff))
            for i in range(qec):
                events.append(struct.unpack_from("<IIQIIQQQQ", data, o)); o += 56
        if typ == 6:  # clock calibration: (cpu ns, gpu ticks)
            cal = struct.unpack_from("<QQ", data, off + 16)
        if size <= 0: break
        off += size
    return freq, queues, events, cal

def main():
    path = sys.argv[1]
    freq, queues, ev, cal = parse(path)
    print(f"{path}: timestamp {freq} Hz, {len(ev)} queue events, calibration {cal}")
    QT = {1: "universal", 2: "compute", 3: "dma"}
    for i, q in enumerate(queues):
        print(f"  queue record {i}: {QT.get(q[2], q[2])}")
    print("  NOTE: an event's queue index is its queue FAMILY (0 graphics; 1 compute, which holds the D3D12 copy queue")
    print("  on RADV without a transfer queue and any title compute queue).")
    f = freq
    g0 = min(e[7] for e in ev if e[7])
    ms = lambda t: (t - g0) / f * 1e3
    c2g = lambda c: ((cal[1] + (c - cal[0]) * f / 1e9) - g0) / f * 1e3
    subs = [(e[3], ms(e[7]), ms(e[8]), c2g(e[6])) for e in ev if e[0] == 0 and e[7] and e[8] > e[7]]
    print("  sanity: submits starting on the GPU before their CPU submit (should be 0):",
          sum(1 for q, a, b, c in subs if a < c - 0.05), "of", len(subs))
    gfx = sorted((a, b, c) for q, a, b, c in subs if q == 0)
    cmp_ = sorted((a, b, c) for q, a, b, c in subs if q != 0)
    busy = []
    for a, b, _ in gfx:
        if busy and a <= busy[-1][1]: busy[-1][1] = max(busy[-1][1], b)
        else: busy.append([a, b])
    tot = sum(b - a for a, b in busy); span = busy[-1][1] - busy[0][0]
    print(f"\ngraphics: {len(gfx)} command buffers, busy {tot:.1f} of {span:.1f} ms")
    for c0, c1, _ in cmp_:
        o = sum(max(0, min(c1, b) - max(c0, a)) for a, b in busy)
        print(f"  compute {c0:8.2f}..{c1:8.2f} ({c1-c0:6.2f} ms), graphics busy during {o:.2f} ms of it")
    end = gfx[0][1]; late_t = held_t = 0.0
    print("\ngraphics idle gaps > 0.2 ms: waiting for the CPU to submit vs submitted and held")
    for a, b, c in gfx[1:]:
        gap = a - end
        if gap > 0.2:
            held = max(0.0, a - max(c, end)); late = max(0.0, min(c, a) - end)
            late_t += late; held_t += held
            print(f"  {end:8.2f}..{a:8.2f} ({gap:6.2f} ms): waiting for CPU {late:6.2f}, held after submit {held:6.2f}")
        end = max(end, b)
    print(f"  total: waiting for CPU {late_t:.1f} ms, submitted but held {held_t:.1f} ms")
    # which semaphores the held submits waited on and who signalled them (events in CPU order per family)
    print("\nheld graphics submits (> 0.2 ms): their waits and the signals submitted before they began")
    ET = ["submit", "signal", "wait", "present"]
    last_waits = {}; sig_by = {}; rows = []
    for e in sorted(ev, key=lambda e: (e[6], e[0] != 2)):
        et, cb, fr, qi, sub, api, cpu, a, b = e
        if et == 1: sig_by.setdefault(api, []).append((c2g(cpu), qi))
        if et == 2: last_waits.setdefault(qi, []).append(api)
        if et == 0: rows.append((qi, ms(a) if a else 0, ms(b) if b else 0, c2g(cpu), last_waits.pop(qi, [])))
    g = [r for r in rows if r[0] == 0 and r[2] > r[1]]
    end = g[0][2]
    for qi, a, b, c, waits in g[1:]:
        if a - end > 0.2 and a - max(c, end) > 0.2:
            print(f"  submitted {c:8.2f}, began {a:8.2f} (held {a - max(c, end):6.2f} ms)")
            for api in waits:
                s = [(round(t, 2), f"family {q}") for t, q in sig_by.get(api, []) if t < a + 1]
                print(f"     semaphore {api:#x}: last signals submitted {s[-3:] or 'none'}")
        end = max(end, b)

if __name__ == "__main__":
    main()
