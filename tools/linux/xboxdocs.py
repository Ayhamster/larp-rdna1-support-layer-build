#!/usr/bin/env python3
"""Mirrors Microsoft's public Xbox/GDK documentation (docs.xbox.com) as Markdown into
$LARP_ROOT/refs-docs/xbox/pages/: every page in llms.txt, then every docs.xbox.com/*.md page they
link to (the API reference is not in llms.txt), breadth-first. Pages that need sign-in come back as
the site's index page and are recorded in gated.txt. Existing files are kept (delete to refetch).

    xboxdocs.py [--workers 4] [--max 20000]
"""
import argparse, concurrent.futures as cf, os, re, threading, urllib.request

ROOT = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))), "refs-docs", "xbox")
PAGES = os.path.join(ROOT, "pages")
LINK = re.compile(r"https://docs\.xbox\.com/[A-Za-z0-9_./%-]+?\.md")
INDEX_MARK = "# XBOX Game Development\n\n> Build and ship games"

ap = argparse.ArgumentParser()
ap.add_argument("--workers", type=int, default=4)
ap.add_argument("--max", type=int, default=20000)
a = ap.parse_args()

def fetch(url):
    req = urllib.request.Request(url, headers={"Accept": "text/markdown, text/plain", "User-Agent": "Mozilla/5.0"})
    for _ in range(3):
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return r.read().decode("utf-8", "replace")
        except Exception:
            pass
    return None

def local(url):
    return os.path.join(PAGES, url[len("https://docs.xbox.com/"):])

def skip(url):
    # Other languages duplicate the English pages.
    return re.match(r"https://docs\.xbox\.com/[a-z]{2}(-[a-z]{2})?/", url) is not None

lock = threading.Lock()
seen, gated, failed = set(), [], []

def visit(url):
    path = local(url)
    if os.path.exists(path) and os.path.getsize(path) > 0:
        text = open(path, encoding="utf-8", errors="replace").read()
    else:
        text = fetch(url)
        if text is None:
            with lock: failed.append(url)
            return []
        if INDEX_MARK in text and not url.endswith("/index.md"):
            with lock: gated.append(url)
            return []
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(text)
    return [u for u in LINK.findall(text) if not skip(u)]

idx = fetch("https://docs.xbox.com/llms.txt") or ""
frontier = sorted({u for u in LINK.findall(idx) if not skip(u)})
for dirpath, _, files in os.walk(PAGES):
    for f in files:
        if f.endswith(".md"):
            frontier.append("https://docs.xbox.com/" + os.path.relpath(os.path.join(dirpath, f), PAGES))
with cf.ThreadPoolExecutor(a.workers) as ex:
    while frontier and len(seen) < a.max:
        batch = [u for u in dict.fromkeys(frontier) if u not in seen][: a.max - len(seen)]
        seen.update(batch)
        frontier = [l for links in ex.map(visit, batch) for l in links if l not in seen]
        print(f"visited {len(seen)}, next {len(set(frontier))}, gated {len(gated)}, failed {len(failed)}", flush=True)
open(os.path.join(ROOT, "gated.txt"), "w").write("\n".join(sorted(gated)) + "\n")
open(os.path.join(ROOT, "failed.txt"), "w").write("\n".join(sorted(failed)) + "\n")
print("pages:", sum(len(f) for _, _, f in os.walk(PAGES)))
