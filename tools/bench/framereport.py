#!/usr/bin/env python3
"""framereport.py: what each frame of a Tracy capture is made of, and one ranked cost table.

    framereport.py <capture base>   e.g. work/profiles/tracy-run236   (reads <base>.events.csv, made with
                                    tracy-csvexport -u -p, and <base>.gpu.csv, made with -g; bench.py's replay
                                    jobs write both)
        [--ops DIR]                 larp frame dumps (frame-N-ops.txt) to join: draws per pipeline
        [--from S] [--to S]         only frames between these seconds of the replay (c seconds)

Frames are the presents (the "frame ms" plot); a frame's GPU work is what ran on the card between its
present and the one before (the card runs ~a frame behind the presents, so at a spike the cost can show one
frame late; totals and medians are not affected). A frame's place on the replay is the "c seconds" plot:
seconds from the control anchor, the same on every run of one recording.

GPU zones (LARP_CARD_TIMES): `phase N[: name]` zones are the title's render phases; the pipeline zones in
them are the leaves: `mesh <hash>` (emulated mesh shading), `draws: ... <hash>` (draws by shader),
`draws` (draws whose pipeline is not named), `compute <hash>`. Busy is the union of every GPU zone.

Writes <base>.frames.csv (a row a frame), <base>.items.csv (a row a phase x pipeline) and prints the report.
"""
import argparse, bisect, collections, csv, re, statistics, sys
from pathlib import Path

ROW = re.compile(r"^(.*),([^,]*),(\d+),(\d+)$")            # gpu: name,src_file,start,duration
EVT = re.compile(r"^(.*),([^,]*),(\d*),(\d+),(\d*),(\d*),([^,]*)$")  # name,src_file,src_line,start,dur,thread,value


def kind(name):
    if name.startswith("mesh "):
        return "mesh"
    if name.startswith("draws: "):
        return "draws by shader"
    if name == "draws":
        return "draws unnamed"
    if name.startswith("compute "):
        return "compute"
    return None


def pct(xs, p):
    if not xs:
        return 0.0
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p / 100 * len(xs)))]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("base")
    ap.add_argument("--ops")
    ap.add_argument("--from", dest="lo", type=float, default=0.0)
    ap.add_argument("--to", dest="hi", type=float, default=1e9)
    ap.add_argument("--top", type=int, default=30)
    a = ap.parse_args()
    base = Path(a.base)

    # --- presents, and their plots
    plots = collections.defaultdict(list)
    for line in open(base.with_suffix(".events.csv")):
        m = EVT.match(line.rstrip("\n"))
        if m and m.group(7) and m.group(1) in ("frame ms", "c seconds", "draws", "dispatches"):
            plots[m.group(1)].append((int(m.group(4)), float(m.group(7))))
    for v in plots.values():
        v.sort()
    if not plots["frame ms"]:
        sys.exit("no `frame ms` plot: export with tracy-csvexport -u -p")
    presents = [t for t, _ in plots["frame ms"]]

    def at(name, t):  # the plot's value nearest at or before t
        v = plots.get(name) or []
        i = bisect.bisect_right(v, (t, float("inf"))) - 1
        return v[i][1] if i >= 0 else None

    frames = []  # (start, end, frame_ms, c)
    for i in range(1, len(presents)):
        c = at("c seconds", presents[i])
        if c is None or c < 0 or not (a.lo <= c <= a.hi):
            continue
        frames.append({"start": presents[i - 1], "end": presents[i], "frame_ms": plots["frame ms"][i][1],
                       "c": c, "draws": at("draws", presents[i]), "dispatches": at("dispatches", presents[i])})
    if not frames:
        sys.exit("no frames after the control anchor (no `c seconds` plot >= 0: a build without it?)")
    starts = [f["start"] for f in frames]
    lo, hi = frames[0]["start"], frames[-1]["end"]

    # --- GPU zones into frames
    phases, leaves, every = [], [], []
    for i, line in enumerate(open(base.with_suffix(".gpu.csv"))):
        m = ROW.match(line.rstrip("\n"))
        if not m or i == 0:
            continue
        n, t, d = m.group(1), int(m.group(3)), int(m.group(4))
        if t + d < lo or t >= hi:
            continue
        every.append((t, t + d))
        if n.startswith("phase "):
            phases.append((t, d, n))
        elif kind(n):
            leaves.append((t, d, n))
    phases.sort()
    pstarts = [p[0] for p in phases]

    def frame_of(t):
        j = bisect.bisect_right(starts, t) - 1
        return j if j >= 0 and t < frames[j]["end"] else None

    def phase_of(t):
        j = bisect.bisect_right(pstarts, t) - 1
        if j >= 0 and t < phases[j][0] + phases[j][1]:
            return phases[j][2]
        return "(outside a phase)"

    n = len(frames)
    for f in frames:
        f.update(busy=0.0, kinds=collections.Counter(), phases=collections.Counter())
    # busy: the union of every zone, cut at frame edges
    every.sort()
    cur = None
    def spend(s, e):
        while s < e:
            j = frame_of(s)
            if j is None:
                k = bisect.bisect_right(starts, s)
                if k >= n:
                    return
                s = starts[k]
                continue
            cut = min(e, frames[j]["end"])
            frames[j]["busy"] += (cut - s) / 1e6
            s = cut
    for s, e in every:
        if cur and s <= cur[1]:
            cur[1] = max(cur[1], e)
        else:
            if cur:
                spend(*cur)
            cur = [s, e]
    if cur:
        spend(*cur)
    for t, d, name in phases:
        j = frame_of(t)
        if j is not None:
            frames[j]["phases"][name] += d / 1e6
    items = collections.defaultdict(lambda: [0.0] * n)  # (phase, pipeline) -> ms per frame
    for t, d, name in leaves:
        j = frame_of(t)
        if j is None:
            continue
        frames[j]["kinds"][kind(name)] += d / 1e6
        items[(phase_of(t), name)][j] += d / 1e6

    # --- the frame dumps: per shader (the hash a Tracy item is named by: mesh shader, pixel shader, compute),
    # ops, vertices x instances or groups, and the first target's size
    ops = collections.defaultdict(lambda: {"ops": 0, "work": 0, "target": ""})
    ops_frames = 0
    if a.ops:
        op = re.compile(r"^\d+ list \S+ (draw|mesh|indirect mesh|indirect kind \d+|indirect draw|dispatch|indirect)\b(.*?)\[([^\]]*)\](?: targets \[\"\S+ (\d+x\d+))?")
        for p in sorted(Path(a.ops).glob("frame-*-ops.txt")):
            ops_frames += 1
            for line in open(p, errors="replace"):
                m = op.match(line)
                if not m:
                    continue
                nums = [] if "indirect" in m.group(1) else re.findall(r"\d+", m.group(2))[:3]
                w = 1
                for x in nums:
                    w *= int(x)
                # every shader of the op: a mesh-path op counts for its mesh shader and its pixel shader
                # (Tracy's `mesh <h>` is the expansion, its `draws: pixel <h>` the raster after it)
                for h in re.findall(r"(?:mesh|pixel|compute) ([0-9a-f]{16})", m.group(3)):
                    o = ops[h]
                    o["ops"] += 1
                    o["work"] += w if nums else 0
                    o["target"] = o["target"] or (m.group(4) or "")
                    if m.group(1).endswith("mesh"):
                        o["mesh_path"] = True

    # --- outputs
    with open(base.with_suffix(".frames.csv"), "w", newline="") as fh:
        w = csv.writer(fh)
        kinds = ["mesh", "draws by shader", "draws unnamed", "compute"]
        w.writerow(["c_s", "frame_ms", "gpu_busy_ms", *kinds, "draws", "dispatches", "top_phase", "top_phase_ms"])
        for f in frames:
            top = f["phases"].most_common(1) or [("", 0)]
            w.writerow([f"{f['c']:.3f}", f"{f['frame_ms']:.2f}", f"{f['busy']:.2f}",
                        *(f"{f['kinds'][k]:.2f}" for k in kinds), f["draws"], f["dispatches"], top[0][0], f"{top[0][1]:.2f}"])
    fm = [f["frame_ms"] for f in frames]
    busy = [f["busy"] for f in frames]
    print(f"{base.name}: {n} frames, c {frames[0]['c']:.1f}-{frames[-1]['c']:.1f} s")
    print(f"frame ms: median {statistics.median(fm):.1f}, p95 {pct(fm, 95):.1f}, max {max(fm):.1f}  "
          f"(fps median {1000 / statistics.median(fm):.1f})")
    print(f"GPU busy ms: median {statistics.median(busy):.1f}, p95 {pct(busy, 95):.1f}  "
          f"= {100 * sum(busy) / sum(fm):.0f}% of the frame time ({'GPU-bound' if sum(busy) / sum(fm) > 0.85 else 'NOT GPU-bound: look at the CPU'})")
    print("\nby kind, ms a frame (mean / p95):")
    for k in ["mesh", "draws by shader", "draws unnamed", "compute"]:
        xs = [f["kinds"][k] for f in frames]
        print(f"  {k:16} {sum(xs) / n:6.1f} / {pct(xs, 95):6.1f}")
    if ops_frames:
        raster = sum(sum(xs) for (ph, name), xs in items.items() if kind(name) == "draws by shader"
                     and (h := re.findall(r"[0-9a-f]{16}", name)) and ops.get(h[-1], {}).get("mesh_path")) / n
        meshx = sum(f["kinds"]["mesh"] for f in frames) / n
        print(f"  the mesh path (from the dumps): expansion {meshx:.1f} + its raster {raster:.1f} = {meshx + raster:.1f} ms"
              f" ({100 * (meshx + raster) / (sum(busy) / n):.0f}% of busy)")
    tot = collections.Counter()
    for f in frames:
        tot.update(f["phases"])
    print("\nphases, ms a frame (mean / p95 / share of busy):")
    for ph, v in tot.most_common(15):
        xs = [f["phases"][ph] for f in frames]
        print(f"  {ph[:40]:40} {v / n:6.1f} / {pct(xs, 95):6.1f} / {100 * v / sum(busy):4.0f}%")
    # timeline: 1 s of the replay a row
    print("\ntimeline (a row a second of the replay): frame ms median, GPU busy, top phase")
    by = collections.defaultdict(list)
    for f in frames:
        by[int(f["c"])].append(f)
    for s in sorted(by):
        fs = by[s]
        ph = collections.Counter()
        for f in fs:
            ph.update(f["phases"])
        top = ph.most_common(1)[0] if ph else ("", 0)
        print(f"  c{s:3d}  {statistics.median(f['frame_ms'] for f in fs):6.1f}  {statistics.median(f['busy'] for f in fs):6.1f}"
              f"  {top[0][:28]} {top[1] / len(fs):.1f}")
    rows = []
    for (ph, name), xs in items.items():
        h = re.findall(r"[0-9a-f]{16}", name)
        rows.append({"phase": ph, "pipeline": name, "kind": kind(name), "mean_ms": sum(xs) / n,
                     "median_ms": statistics.median(xs), "p95_ms": pct(xs, 95),
                     "share": 100 * sum(xs) / sum(busy), "worst_c": frames[max(range(n), key=lambda i: xs[i])]["c"],
                     **({"dump_ops": ops[h[-1]]["ops"] / ops_frames, "dump_work": ops[h[-1]]["work"] / ops_frames,
                         "target": ops[h[-1]]["target"] + (" mesh path" if ops[h[-1]].get("mesh_path") else "")} if ops_frames and h and h[-1] in ops else
                        {"dump_ops": "", "dump_work": "", "target": ""})})
    rows.sort(key=lambda r: -r["mean_ms"])
    with open(base.with_suffix(".items.csv"), "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=list(rows[0]))
        w.writeheader()
        w.writerows(rows)
    print(f"\ncost table, top {a.top} of {len(rows)} (phase x pipeline; ms a frame mean / p95, share of busy, worst at c):")
    for r in rows[: a.top]:
        extra = (f"  [{r['dump_ops']:.0f} ops, {r['dump_work']:.0f} verts*inst/groups, {r['target']}]"
                 if r["dump_ops"] != "" else "")
        print(f"  {r['mean_ms']:6.2f} / {r['p95_ms']:6.2f}  {r['share']:4.1f}%  c{r['worst_c']:5.1f}  "
              f"{r['phase'][:24]:24} {r['pipeline'][:60]}{extra}")
    print(f"\nwritten: {base.with_suffix('.frames.csv').name}, {base.with_suffix('.items.csv').name}")


main()
