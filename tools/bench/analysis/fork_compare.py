#!/usr/bin/env python3
"""fork_compare.py [RUN ...]: the fork comparison of 2026-12-09 (docs/research/fork-comparison.md), from bench.db.

Default: every run of jobs 297 on. Per run: its job's label, build, card, status.
  route runs: per spot hold, the median and p90 of larp's 5-second host reports (fps, ms/frame), and how many.
  timed runs: the last WINDOW s before the run stopped (larp: host reports; Vesper: VESPER_FRAME_CSV, every frame).
Frames the runs took (route: cap-<run>/; timed: the Vulkan snapshot folder named in the log) show what was on screen.
"""
import json, re, sqlite3, statistics as st, sys, datetime as dt
from pathlib import Path

DB = Path.home() / "git/larp/work/bench/bench.db"
ANSI = re.compile(r"\x1b\[[0-9;]*m")
TS = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z")
REPORT = re.compile(r"([\d.]+) fps, ([\d.]+) ms/frame")
WINDOW = 480

def when(line):
    m = TS.match(line)
    return dt.datetime.fromisoformat(m.group(1)).replace(tzinfo=dt.timezone.utc).timestamp() if m else None

def pct(v, q):
    v = sorted(v); return v[min(len(v) - 1, int(q * len(v)))] if v else float("nan")

def route(log):
    spots, cur, out = [], None, {}
    for raw in open(log, errors="replace"):
        line = ANSI.sub("", raw)
        if "spots: holding " in line:
            cur = line.split("spots: holding ")[1].split()[0]; out.setdefault(cur, [])
        elif "hold done" in line:
            cur = None
        elif cur and (m := REPORT.search(line)):
            out[cur].append((float(m.group(1)), float(m.group(2))))
    return out

def timed_larp(log, stop_t):
    rows = []
    for raw in open(log, errors="replace"):
        line = ANSI.sub("", raw)
        if (m := REPORT.search(line)) and (t := when(line)) and stop_t - WINDOW <= t <= stop_t:
            rows.append((float(m.group(1)), float(m.group(2))))
    return rows

def timed_vesper(log):
    csv = Path(str(log).replace("/play-", "/vesper-frames-").replace(".log", ".csv"))
    if not csv.exists():
        return None, csv
    rows = []
    for l in open(csv):
        f = l.strip().split(",")
        try: rows.append((float(f[0]), float(f[1])))
        except (ValueError, IndexError): pass
    if not rows:
        return [], csv
    end = rows[-1][0]
    return [ms for t, ms in rows if t >= end - WINDOW * 1000], csv

def main():
    c = sqlite3.connect(DB)
    ids = [int(a) for a in sys.argv[1:]] or [r[0] for r in c.execute("SELECT r.id FROM runs r WHERE r.job_id>=297 ORDER BY r.id")]
    for rid in ids:
        r = c.execute("""SELECT r.id, r.kind, r.status, r.end_reason, r.log, r.started, r.ended, j.params, s.profile, s.gpu, s.build
                         FROM runs r JOIN jobs j ON j.id=r.job_id JOIN setups s ON s.id=r.setup_id WHERE r.id=?""", (rid,)).fetchone()
        if not r:
            continue
        _, kind, status, reason, log, t0, t1, params, profile, gpu, build = r
        label = json.loads(params).get("label", "")
        print(f"== run {rid}  {gpu}  {profile}  {kind}  [{label}]  {status}: {(reason or '')[:90]}")
        if not log or not Path(log).exists() or kind == "preload":
            continue
        if kind == "route":
            for spot, v in route(log).items():
                fps = [a for a, b in v]; ms = [b for a, b in v]
                if v:
                    print(f"   {spot:10} fps median {st.median(fps):5.1f}  ms/frame median {st.median(ms):6.1f}  p90 {pct(ms, .9):6.1f}  (n={len(v)} reports)")
        elif kind == "timed":
            if "vesper" in profile:
                ms, csv = timed_vesper(log)
                if ms is None:
                    print(f"   no frame CSV ({csv.name})")
                elif ms:
                    print(f"   last {WINDOW} s: {len(ms)} frames, frame ms median {st.median(ms):.1f} (fps {1000/st.median(ms):.1f}), "
                          f"p90 {pct(ms, .9):.1f}, p99 {pct(ms, .99):.1f}   [{csv.name}]")
            else:
                v = timed_larp(log, (t1 or t0))
                if v:
                    ms = [b for a, b in v]
                    print(f"   last {WINDOW} s: {len(v)} reports, ms/frame median {st.median(ms):.1f} (fps {1000/st.median(ms):.1f}), p90 {pct(ms, .9):.1f}")
        # Caches: a route or timed run should translate nothing and make no pipeline without its blob (its preload
        # or warm-up did); misses here mean the run compiled shaders while it was being measured.
        cache = {}
        for raw in open(log, errors="replace"):
            for k in ("shader_cache_hits", "shader_cache_misses", "created_without_blob", "loaded_with_blob"):
                if (m := re.search(rf"\b{k}=(\d+)", ANSI.sub("", raw))):
                    cache[k] = int(m.group(1))
        if cache:
            print("   caches: " + ", ".join(f"{k} {v}" for k, v in cache.items())
                  + ("   <-- compiled during the run" if cache.get("shader_cache_misses") or cache.get("created_without_blob") else ""))
        snap = [l for l in open(log, errors="replace") if l.startswith("# snapshots=")]
        if snap:
            print(f"   frames: {snap[0].split('=')[1].split()[0]}")

if __name__ == "__main__":
    main()
