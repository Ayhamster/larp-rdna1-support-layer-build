#!/usr/bin/env python3
"""CPU time by function in a larp run, from `perf record` of the game process.

    cpuprof.py PERF_DATA MAPS --game-base 0x... [--top 50] [--callers]

perf cannot name the code Wine runs from anonymous memory (the title's image, larp.exe), so samples
are sorted here by the process's memory map (`MAPS`: /proc/<pid>/maps taken while it ran):
- the title (`--game-base`, larp's "image mapped base=" log line): RVA -> IDA function
  (work/re/<id>/game_scarlett_master.exe.functions.tsv, Hex-Rays names `sub_<EA>`), so
  `tools/linux/re.sh decomp <RVA>` shows it;
- larp.exe (the mapping named .../larp.exe and the code after it): RVA -> function by its PDB
  (llvm-symbolizer, the .pdb beside the .exe);
- everything else: perf's own DSO and symbol.
Self time (the sampled instruction's function), as a share of all samples."""
import argparse, bisect, collections, re, subprocess, sys
from pathlib import Path

WORK = Path(__file__).resolve().parents[3] / "work"


def load_functions(tsv):
    starts, rows = [], []
    for line in open(tsv):
        if line.startswith("#"):
            continue
        a, b, name = line.rstrip("\n").split("\t")[:3]
        starts.append(int(a, 16))
        rows.append((int(a, 16), int(b, 16), name))
    return starts, rows


def larp_exe_range(maps):
    """(base, end, path) of larp.exe: its header mapping and the anonymous sections right after it."""
    lines = [l.split() for l in open(maps)]
    for i, f in enumerate(lines):
        if len(f) >= 6 and f[5].endswith("larp.exe"):
            base = int(f[0].split("-")[0], 16)
            end = int(f[0].split("-")[1], 16)
            for g in lines[i + 1:]:
                lo, hi = (int(x, 16) for x in g[0].split("-"))
                if lo != end or (len(g) >= 6 and g[5]):
                    break
                end = hi
            return base, end, f[5]
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("perf_data")
    ap.add_argument("maps")
    ap.add_argument("--game-base", required=True, type=lambda s: int(s, 16))
    ap.add_argument("--game-size", type=lambda s: int(s, 16), default=0x8000000)
    ap.add_argument("--functions", default=str(next(WORK.glob("re/*/game_scarlett_master.exe.functions.tsv"))))
    ap.add_argument("--top", type=int, default=50)
    ap.add_argument("--tid", type=int, action="append", help="only these threads' samples count")
    ap.add_argument("--hz", type=float, default=499, help="perf's -F, for each thread's busy share")
    ap.add_argument("--seconds", type=float, default=0, help="the recording's length, for each thread's busy share")
    a = ap.parse_args()

    starts, rows = load_functions(a.functions)
    larp = larp_exe_range(a.maps)
    out = subprocess.run(["perf", "script", "-i", a.perf_data, "-F", "tid,comm,ip,sym,dso", "-G"],
                         capture_output=True, text=True).stdout
    counts = collections.Counter()
    larp_ips = collections.Counter()
    total = 0
    pat = re.compile(r"^\s*(.*?)\s+(\d+)\s+([0-9a-f]+)\s+(.*?)\s*\((.*)\)\s*$")
    threads = collections.Counter()
    for line in out.splitlines():
        m = pat.match(line)
        if not m:
            continue
        comm, tid = m.group(1), int(m.group(2))
        ip, sym, dso = int(m.group(3), 16), m.group(4), m.group(5)
        threads[(tid, comm)] += 1
        if a.tid and tid not in a.tid:
            continue
        total += 1
        if a.game_base <= ip < a.game_base + a.game_size:
            rva = ip - a.game_base
            k = bisect.bisect_right(starts, rva) - 1
            name = rows[k][2] if k >= 0 and rows[k][0] <= rva < rows[k][1] else f"game+{rva:#x}?"
            counts[("game", name, f"{rows[k][0]:#x}" if k >= 0 else "")] += 1
        elif larp and larp[0] <= ip < larp[1]:
            larp_ips[ip - larp[0]] += 1
        else:
            counts[(Path(dso).name, sym if sym and sym != "[unknown]" else "?", "")] += 1
    if larp_ips:
        exe = larp[2]
        addrs = sorted(larp_ips)
        res = subprocess.run(["llvm-symbolizer", "--obj", exe, "--functions=linkage", "--no-inlines", "--demangle"],
                             input="\n".join(f"{0x140000000 + r:#x}" for r in addrs), capture_output=True, text=True).stdout
        blocks = [b.split("\n") for b in res.strip().split("\n\n")]
        for r, b in zip(addrs, blocks):
            name = b[0] if b and b[0] and b[0] != "??" else f"larp+{r:#x}"
            name = re.sub(r"::h[0-9a-f]{16}$", "", name)
            counts[("larp.exe", name, "")] += larp_ips[r]
    if not total:
        sys.exit("no samples")
    by_module = collections.Counter()
    for (mod, _, _), n in counts.items():
        by_module[mod] += n
    print(f"{total} samples")
    print("by module:")
    for mod, n in by_module.most_common(15):
        print(f"  {100 * n / total:6.2f}%  {mod}")
    print("by thread (busy: samples / (seconds x hz)):")
    for (tid, comm), n in threads.most_common(15):
        busy = f"{100 * n / (a.seconds * a.hz):5.1f}% busy" if a.seconds else ""
        print(f"  {100 * n / total:6.2f}%  {tid:8} {comm[:30]:30} {busy}")
    print(f"top {a.top} functions (self):")
    for (mod, name, rva), n in counts.most_common(a.top):
        print(f"  {100 * n / total:6.2f}%  {mod:28} {name[:110]} {rva}")


if __name__ == "__main__":
    main()
