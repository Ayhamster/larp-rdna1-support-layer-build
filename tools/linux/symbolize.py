#!/usr/bin/env python3
"""Names perf samples in title code, which perf cannot: the title is mapped by larp (through Wine's
loader, from a patched copy in the cache) and has no symbols. Frames are resolved with IDA's
<image>.functions.tsv (tools/linux/re.sh pull) and the bases larp prints in the run's log
("mapped at  0x...", "title dll  NAME at 0x...").

    symbolize.py PERF_DATA [--log work/logs/play.log] [--re work/re/<id>] [--top 40] [--folded OUT]

Prints the hottest functions by self samples; --folded writes collapsed stacks (root first) for
inferno-flamegraph / flamegraph.pl / speedscope.
"""
import argparse, bisect, collections, glob, os, re, subprocess, sys

here = os.path.dirname(os.path.abspath(__file__))
work = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(here))), "work")

ap = argparse.ArgumentParser()
ap.add_argument("data")
ap.add_argument("--log", default=os.path.join(work, "logs", "play.log"))
ap.add_argument("--re", default=None, help="folder with <image>.functions.tsv (default: newest work/re/*)")
ap.add_argument("--top", type=int, default=40)
ap.add_argument("--folded")
a = ap.parse_args()

if a.re is None:
    dirs = sorted(glob.glob(os.path.join(work, "re", "*")), key=os.path.getmtime)
    a.re = dirs[-1] if dirs else ""

# Bases from the run's log.
images = []  # (base, name)
for line in open(a.log, errors="replace"):
    m = re.match(r"mapped at\s+(0x[0-9a-f]+)", line)
    if m:
        images.append((int(m.group(1), 16), "game_scarlett_master.exe"))
    m = re.match(r"title dll\s+(\S+) at (0x[0-9a-f]+)", line)
    if m:
        images.append((int(m.group(2), 16), m.group(1)))

class Table:
    def __init__(self, name, base, path):
        self.name, self.base = name, base
        self.starts, self.ends, self.names = [], [], []
        if path and os.path.exists(path):
            for l in open(path, errors="replace"):
                if l.startswith("#"):
                    continue
                s, e, n = l.rstrip("\n").split("\t", 2)
                self.starts.append(int(s, 16)); self.ends.append(int(e, 16)); self.names.append(n)
        self.size = max(self.ends) if self.ends else 0x10000000

    def lookup(self, ip):
        rva = ip - self.base
        if not 0 <= rva < self.size:
            return None
        i = bisect.bisect_right(self.starts, rva) - 1
        if i >= 0 and rva < self.ends[i]:
            return "%s!%s" % (self.name, self.names[i])
        return "%s+0x%x" % (self.name, rva)

tables = [Table(n, b, os.path.join(a.re, n + ".functions.tsv")) for b, n in images]
if not tables:
    print("no 'mapped at' line in %s: title frames stay unnamed" % a.log, file=sys.stderr)
elif not any(t.starts for t in tables):
    print("no functions.tsv in %r (re.sh pull): title frames get image+rva only" % a.re, file=sys.stderr)

def name(ip, sym, dso):
    for t in tables:
        r = t.lookup(ip)
        if r:
            return r
    if sym and sym != "[unknown]":
        return sym
    return "%s+0x%x" % (os.path.basename(dso) if dso else "?", ip)

perf = subprocess.Popen(["perf", "script", "-i", a.data, "-F", "comm,tid,ip,sym,dso", "--no-inline"],
                        stdout=subprocess.PIPE, text=True, errors="replace")
self_count = collections.Counter()
folded = collections.Counter()
stack, comm, total = [], "?", 0
frame = re.compile(r"^\s+([0-9a-f]+)\s+(.*?)\s+\((.*)\)$")

def flush():
    global total
    if stack:
        total += 1
        self_count[stack[0]] += 1
        folded[";".join([comm] + stack[::-1])] += 1

for line in perf.stdout:
    if not line.strip():
        flush(); stack = []
        continue
    m = frame.match(line)
    if m:
        ip = int(m.group(1), 16)
        stack.append(name(ip, m.group(2), m.group(3)))
    elif not line.startswith((" ", "\t")):
        flush(); stack = []
        comm = line.split()[0] if line.split() else "?"
flush()

print("%d samples" % total)
for n, c in self_count.most_common(a.top):
    print("%6.2f%%  %7d  %s" % (100.0 * c / max(total, 1), c, n))
if a.folded:
    with open(a.folded, "w") as fh:
        for k, c in folded.items():
            fh.write("%s %d\n" % (k.replace(" ", "_"), c))
    print("folded stacks:", a.folded)
