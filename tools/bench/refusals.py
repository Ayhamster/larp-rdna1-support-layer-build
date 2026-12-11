#!/usr/bin/env python3
"""What a run could not draw, by reason: pipelines refused or without a host pipeline (with the shader kinds
involved and the host/vkd3d errors next to them), and draws dropped per frame by reason.

    refusals.py RUN_ID | LOG_PATH [--examples N]
"""
import re
import sqlite3
import sys
from collections import Counter, defaultdict
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;]*m")
DB = Path(__file__).resolve().parents[3] / "work" / "bench" / "bench.db"


def log_path(arg):
    if arg.isdigit():
        row = sqlite3.connect(DB).execute("SELECT log FROM runs WHERE id=?", (int(arg),)).fetchone()
        if not row or not row[0]:
            sys.exit(f"run {arg}: no log")
        return Path(row[0])
    return Path(arg)


def kinds(shaders):
    return "+".join(sorted(set(re.findall(r"(vertex|pixel|mesh|compute|geometry|amplification|hull|domain)", shaders))))


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    path = log_path(sys.argv[1])
    examples = int(sys.argv[sys.argv.index("--examples") + 1]) if "--examples" in sys.argv else 2
    refused = Counter()          # (reason, kinds)
    sample = defaultdict(list)
    host_err = Counter()         # vkd3d/driver lines in the 3 lines before a refusal
    drops = defaultdict(list)    # reason -> per-frame values
    recent = []
    for line in path.read_text(errors="replace").splitlines():
        line = ANSI.sub("", line)
        m = re.search(r"host pipeline: (refused|none for this pipeline,?)\s*(.*?)\s*shaders=(\[.*?\])", line)
        if m:
            reason = (m.group(1) + " " + m.group(2)).strip()
            reason = re.sub(r"0x[0-9a-fA-F]+", "X", reason)
            key = (reason, kinds(m.group(3)))
            refused[key] += 1
            if len(sample[key]) < examples:
                sample[key].append(m.group(3)[:160])
            for r in recent:
                if re.search(r"err:|warn:vkd3d|VUID|error", r) and "larp_gpu" not in r:
                    host_err[re.sub(r"^[0-9.]+:[0-9a-f]+:[0-9a-f]+:", "", r)[:220]] += 1
        m = re.search(r"draws dropped without a host pipeline: ([0-9.]+) a frame, (.*)", line)
        if m:
            reason = re.sub(r"[0-9a-f]{16}", "H", m.group(2))
            reason = re.sub(r"\[.*?\]", "[..]", reason)
            drops[reason].append(float(m.group(1)))
        recent = (recent + [line])[-3:]
    print(f"{path}")
    print(f"\npipelines without a host pipeline: {sum(refused.values())}")
    for (reason, k), n in refused.most_common():
        print(f"  {n:6}  {k or '?':22} {reason}")
        for s in sample[(reason, k)]:
            print(f"          e.g. {s}")
    if host_err:
        print("\nhost/vkd3d messages next to refusals:")
        for t, n in host_err.most_common(10):
            print(f"  {n:6}  {t}")
    if drops:
        print("\ndraws dropped per frame (mean over reports, by reason):")
        for reason, v in sorted(drops.items(), key=lambda kv: -sum(kv[1]) / len(kv[1])):
            print(f"  {sum(v) / len(v):8.1f}  ({len(v)} reports)  {reason}")


if __name__ == "__main__":
    main()
