#!/usr/bin/env python3
"""Why one run is faster than another: the medians of larp's per-frame reports over each run's in_game
window (from the bench DB's phases), side by side.

    tools/bench/compare.py RUN [RUN ...]
    tools/bench/compare.py --card RUN [RUN ...]   the card's time by program (runs with LARP_CARD_TIMES=1)
    ... --at X,Y                                   only while the run's focus stood within 50 units of X,Y

Only lines logged while the run was in_game count (never the menu or loading). Groups:
  frame      what the host report says a frame took, and how much of it larp spent preparing
  card       whether the card was the bottleneck: idle ms (nothing of ours queued), idle behind our
             submitting thread, the submitting thread waiting for the card
  bus        bytes over PCIe a frame: copy-queue feeds, heap feeds, scratch kept on the card or not
  settles    synchronisation stalls (title memory read back, waits)
"""
import datetime as dt
import json
import re
import sqlite3
import statistics
import sys
from pathlib import Path

DB = Path.home() / "git/larp/work/bench/bench.db"
ANSI = re.compile(r"\x1b\[[0-9;]*m")
TS = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+)Z")
NUM = r"([\d.]+)"

# (group, name, line regex with one capture)
METRICS = [
    ("frame", "fps", rf"{NUM} fps, [\d.]+ ms/frame"),
    ("frame", "ms/frame", rf"[\d.]+ fps, {NUM} ms/frame"),
    ("frame", "ms preparing (CPU)", rf"ms/frame \({NUM} ms preparing"),
    ("frame", "draws/frame", rf"{NUM} draws/frame"),
    ("frame", "dropped draws/frame", rf"dropped per frame: {NUM} without a host pipeline"),
    ("frame", "indirect executions/frame (record UAV earlier)", rf"own record per frame, by what orders the record: {NUM} unclamped"),
    ("frame", "indirect executions/frame (record from elsewhere)", rf"{NUM} unclamped with the record bound as a UAV nowhere"),
    ("card", "card idle ms (nothing queued)", rf"the card's clock per frame: nothing of ours queued {NUM} ms"),
    ("card", "card busy %", rf"the card about {NUM}% busy"),
    ("card", "card idle behind submit thread ms", rf"{NUM} ms of that while the submitting thread was working"),
    ("card", "submit thread waiting for card ms", rf"the submitting thread stood waiting for the card {NUM} ms"),
    ("bus", "copy queue: fed heap MB", rf"copies sent \(MB\) of the fed graphics heap [\d.]+ \({NUM}\)"),
    ("bus", "copy queue: buffer objects MB", rf"of buffer objects [\d.]+ \({NUM}\)"),
    ("bus", "copy queue: taken buffers MB", rf"of taken buffers [\d.]+ \({NUM}\)"),
    ("bus", "heapfeed: cache write-backs MB", rf"copies queued \(MB\) at cache write-backs [\d.]+ \({NUM}\)"),
    ("bus", "list scratch on card MB (total)", rf"list scratch \d+ chunks {NUM} MB"),
    ("bus", "list scratch chunks on card (total)", rf"list scratch {NUM} chunks"),
    ("settles", "settles/frame", rf"submissions sent ahead per frame: [\d.]+ in {NUM} settles"),
    ("settles", "ms waiting for card in settles", rf"settles, {NUM} ms waiting for the card in them"),
    ("settles", "title-memory-read settles/frame", rf"settles for title memory read per frame \(with the relay\): {NUM},"),
]
COMPILED = [(g, n, re.compile(r)) for g, n, r in METRICS]


AT = None  # (x, y): only the time the run's focus stood within 50 units of it (--at x,y)


def at_spans(c, run, started):
    """Stretches of in_game beacon samples whose focus is within 50 units of AT (wall clock)."""
    spans, begin, last = [], None, None
    for t, data in c.execute("select t, data from samples where run_id=? order by t", (run,)):
        b = json.loads(data)
        if "focus" not in b:
            continue
        f = b["focus"]
        here = b.get("phase") == "in_game" and f is not None and abs(f[0] - AT[0]) < 50 and abs(f[1] - AT[1]) < 50
        if here and begin is None:
            begin = t
        elif not here and begin is not None:
            spans.append((started + begin, started + t)); begin = None
        last = t
    if begin is not None:
        spans.append((started + begin, started + last))
    return spans


def window(c, run):
    row = c.execute("select log, started, kind from runs where id=?", (run,)).fetchone()
    if not row:
        sys.exit(f"no run {run}")
    log, started, _ = row
    if AT:
        return Path(log), at_spans(c, run, started)
    phases = c.execute("select t, phase from phases where run_id=? order by t", (run,)).fetchall()
    spans, begin = [], None
    for t, ph in phases:
        if ph == "in_game" and begin is None:
            begin = started + t
        elif ph != "in_game" and ph not in ("goal", "input") and begin is not None:
            spans.append((begin, started + t)); begin = None
    if begin is not None:
        spans.append((begin, float("inf")))
    return Path(log), spans


def collect(run):
    c = sqlite3.connect(DB)
    log, spans = window(c, run)
    gpu = (c.execute("select s.gpu from runs r join setups s on s.id=r.setup_id where r.id=?", (run,)).fetchone() or ["?"])[0]
    values = {n: [] for _, n, _ in COMPILED}
    if not spans:
        return gpu, values, 0.0
    with open(log, errors="replace") as f:
        for line in f:
            line = ANSI.sub("", line)
            m = TS.match(line)
            if not m:
                continue
            t = dt.datetime.fromisoformat(m.group(1)).replace(tzinfo=dt.timezone.utc).timestamp()
            if not any(a <= t < b for a, b in spans):
                continue
            for _, n, rx in COMPILED:
                if mm := rx.search(line):
                    values[n].append(float(mm.group(1)))
    seconds = sum(min(b, 1e18) - a for a, b in spans if b != float("inf"))
    return gpu, values, seconds


CARD = re.compile(r"the card's time by what ran .*?per frame over ([\d.]+) frames")
WORK = re.compile(r"(.*) ([\d.]+) \(([\d.]+), ([\d.]+)\)$")


def card_times(run):
    """Per kind of card work, the share of the in_game wall time it kept the card busy (%), from
    LARP_CARD_TIMES reports logged in_game: robust to frames of very different lengths."""
    c = sqlite3.connect(DB)
    log, spans = window(c, run)
    sums, frames = {}, 0.0
    with open(log, errors="replace") as f:
        for line in f:
            if "the card's time by what ran" not in line:
                continue
            line = ANSI.sub("", line)
            m = TS.match(line)
            t = dt.datetime.fromisoformat(m.group(1)).replace(tzinfo=dt.timezone.utc).timestamp() if m else 0
            if not any(a <= t < b for a, b in spans):
                continue
            n = float(CARD.search(line).group(1))
            heavy = line.split("the longest stretch in ms): ", 1)[1].split("; the draws of all pipelines", 1)[0]
            for item in heavy.split("; "):
                if w := WORK.match(item.strip()):
                    sums[w.group(1)] = sums.get(w.group(1), 0.0) + float(w.group(2)) * n
            frames += n
    seconds = sum(b - a for a, b in spans if b != float("inf")) or 1.0
    return {k: v / (seconds * 10.0) for k, v in sums.items()}, frames


def card_main(runs):
    data = [card_times(r) for r in runs]
    print(f"{'card work, % of in_game wall time (top-40 per report)':60}" + "".join(f"{'run ' + str(r):>11}" for r in runs))
    print(f"{'frames':60}" + "".join(f"{n:>11.0f}" for _, n in data))
    keys = sorted({k for d, _ in data for k in d}, key=lambda k: -max(d.get(k, 0) for d, _ in data))
    for k in keys[:40]:
        print(f"{k[:60]:60}" + "".join(f"{d.get(k, 0):>11.2f}" for d, _ in data))
    print(f"{'sum of listed':60}" + "".join(f"{sum(d.values()):>11.1f}" for d, _ in data))


def places(run):
    """Where the run stood in_game, from the beacon's focus in its samples: places 50 units
    apart, the one it spent most samples at, and its share; None if no build reported a focus."""
    c = sqlite3.connect(DB)
    seen = {}
    for (data,) in c.execute("select data from samples where run_id=? and phase='in_game'", (run,)):
        f = json.loads(data).get("focus")
        if f:
            key = tuple(round(v / 50) * 50 for v in f[:2])
            seen.setdefault(key, []).append(f)
    if not seen:
        return None
    key, fs = max(seen.items(), key=lambda kv: len(kv[1]))
    mean = [sum(f[i] for f in fs) / len(fs) for i in range(3)]
    return f"{mean[0]:.0f},{mean[1]:.0f},{mean[2]:.0f} {100 * len(fs) / sum(map(len, seen.values())):.0f}%"


def card_mhz(run):
    """Median core clock of an NVIDIA run's busy in_game samples (bench.py's "nv" samples)."""
    c = sqlite3.connect(DB)
    v = [json.loads(d)["nv"]["mhz"] for (d,) in c.execute(
        "select data from samples where run_id=? and phase='in_game' and data like '{\"nv\"%'", (run,))
        if json.loads(d)["nv"]["util"] >= 50]
    return f"{statistics.median(v):.0f}" if v else "-"


def main():
    global AT
    if "--at" in sys.argv:
        i = sys.argv.index("--at")
        AT = tuple(float(v) for v in sys.argv[i + 1].split(",")[:2])
        del sys.argv[i:i + 2]
    if sys.argv[1:2] == ["--card"]:
        return card_main([int(a) for a in sys.argv[2:]])
    runs = [int(a) for a in sys.argv[1:]]
    if not runs:
        sys.exit(__doc__)
    data = [collect(r) for r in runs]
    width = 38
    print(f"{'':{width}}" + "".join(f"{'run ' + str(r):>14}" for r in runs))
    print(f"{'card':{width}}" + "".join(f"{g:>14}" for g, _, _ in data))
    print(f"{'in_game seconds':{width}}" + "".join(f"{s:>14.0f}" for _, _, s in data))
    print(f"{'card MHz (NVIDIA, busy in_game)':{width}}" + "".join(f"{card_mhz(r):>14}" for r in runs))
    print(f"{'where (focus, share of in_game)':{width}}" + "".join(f"{places(r) or '-':>22}" for r in runs))
    group = None
    for g, n, _ in COMPILED:
        if g != group:
            print(f"-- {g}"); group = g
        cells = []
        for _, values, _ in data:
            v = values[n]
            cells.append(f"{statistics.median(v):>14.2f}" if v else f"{'-':>14}")
        print(f"{n:{width}}" + "".join(cells))
    print("medians over larp's reports logged in_game; '-' = not reported in that window")


if __name__ == "__main__":
    main()
