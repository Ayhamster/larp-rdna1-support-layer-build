#!/usr/bin/env python3
"""shaderstats.py: the driver's statistics for the shaders a cost table names.

    shaderstats.py <items.csv> <log> [--top N]

<items.csv> is framereport.py's cost table; <log> a run's log with LARP_SHADER_HASH_MAP=1 (lines
`LARP-SHADER-MAP title=<h> stage=<s> variant=<v> vkd3d=<h>`) and our vkd3d-proton's
VKD3D_LARP_PIPELINE_STATS=1 (lines `LARP-STATS hash=<h> exe=..` for compute, `LARP-STATS stages=<flag>:<h>,..
exe=.. <name> subgroup=..: Name=value; ..` for graphics). A Tracy item's hash is a title hash: `mesh <h>`
(the mesh program's expansion, a compute pipeline), `draws: pixel <h>` (the pixel program), `compute <h>`.
For each: its vkd3d hash(es) and, of the pipelines using that code, the statistics of the executable that
runs it (for pixel programs, the fragment executable; the worst of the pipelines: most registers).
"""
import argparse, collections, csv, re

STAGE_BITS = {"vertex": 0x1, "pixel": 0x10, "compute": 0x20, "mesh": 0x20}
EXE = {0x1: ("vertex", "Vertex"), 0x10: ("fragment", "Fragment"), 0x20: ("compute", "Compute")}
KEEP = ["VGPRs", "SGPRs", "Spilled VGPRs", "Spilled SGPRs", "Scratch size", "LDS size", "Subgroups per SIMD",
        "Instructions", "Code size", "Register Count", "Local Memory Size", "Stack Size"]

ap = argparse.ArgumentParser()
ap.add_argument("items"); ap.add_argument("log"); ap.add_argument("--top", type=int, default=25)
a = ap.parse_args()

maps = collections.defaultdict(set)   # (title, stage) -> {(variant, vkd3d)}
stats = collections.defaultdict(list)  # vkd3d hash -> [(exe name, {stat: value})]
for line in open(a.log, errors="replace"):
    m = re.search(r"LARP-SHADER-MAP title=(\w+) stage=(\w+) variant=([\w-]+) vkd3d=([0-9a-f]+)", line)
    if m:
        maps[(m.group(1), m.group(2))].add((m.group(3), m.group(4)))
        continue
    m = re.search(r"LARP-STATS (hash=([0-9a-f]+)|stages=(\S+)) exe=\d+ (.*?) subgroup=(\d+):(.*)", line)
    if not m:
        continue
    vals = {k.strip(): v.strip() for k, v in re.findall(r"\s*([^=;]+)=([^;]*);", m.group(6))}
    vals["subgroup"] = m.group(5)
    name = m.group(4)
    if m.group(2):
        stats[m.group(2)].append((name, vals))
    else:
        for part in m.group(3).split(","):
            flag, h = part.split(":")
            bit = int(flag, 16)
            # the executable that runs this stage's code (RADV names them "Vertex Shader", "Fragment Shader", ...;
            # a stage merged into another's executable is matched by the word)
            if bit in EXE and EXE[bit][1].lower() in name.lower():
                stats[h].append((name, vals))

def num(v):
    try:
        return float(v)
    except (TypeError, ValueError):
        return -1

print(f"{len(maps)} title programs mapped, {len(stats)} vkd3d hashes with statistics\n")
rows = list(csv.DictReader(open(a.items)))[: a.top]
print(f"{'ms':>6} {'item':58} {'variant':10} " + " ".join(f"{k[:10]:>10}" for k in KEEP if k not in ("Register Count", "Local Memory Size", "Stack Size")))
for r in rows:
    h = re.findall(r"[0-9a-f]{16}", r["pipeline"])
    label = f"{r['phase'][:22]} | {r['pipeline'][:34]}"
    if not h:
        print(f"{float(r['mean_ms']):6.2f} {label:58} (no program named)")
        continue
    stage = "mesh" if r["kind"] == "mesh" else "compute" if r["kind"] == "compute" else "pixel"
    found = False
    for variant, vh in sorted(maps.get((h[-1], stage), [])):
        if not stats.get(vh):
            continue
        name, best = max(stats[vh], key=lambda nv: num(nv[1].get("VGPRs", nv[1].get("Register Count"))))
        cols = " ".join(f"{best.get(k, '-')[:10]:>10}" for k in KEEP if k not in ("Register Count", "Local Memory Size", "Stack Size"))
        print(f"{float(r['mean_ms']):6.2f} {label:58} {variant[:10]:10} {cols}  [{name}, {len(stats[vh])} pipelines]")
        found = True
    if not found:
        print(f"{float(r['mean_ms']):6.2f} {label:58} (no statistics: {len(maps.get((h[-1], stage), []))} variants mapped)")
