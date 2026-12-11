# Persistent Hex-Rays decompile service for one larp title image (runs inside the IDA container, as root).
# Keeps <root>/<image>.i64 open (IDA_ROOT, IDA_IMAGE), so analysis and database loading happen once.
#
#   queue/<id>.req   one request per line: 0xADDR | !names | !save   (written by tools/linux/re.sh)
#   queue/<id>.done  written when every line of <id>.req is handled
#   decomp/0x%x.c  cache, one file per function start (header: name, size, callers, callees)
#
# Requests always win. When the queue is empty the daemon sweeps every function, smallest
# first, so the cache fills up in the background ("decompile once, read many times").
# Functions above SWEEP_MAX bytes are skipped by the sweep and only decompiled on request.
#
# Pool: `ida_daemon.py --worker I --workers N` runs worker I of N on its own copy of the
# database (w<I>/<image>.i64, made by tools/linux/re.sh). Workers claim a request by renaming it, so a
# giant function ties up one worker, not the queue; the sweep is split by index modulo N.
import os, sys, time, glob, traceback, re
import idapro

def arg(name, default):
    return int(sys.argv[sys.argv.index(name) + 1]) if name in sys.argv else default

WORKER, WORKERS = arg("--worker", 0), arg("--workers", 1)
ROOT = os.environ["IDA_ROOT"]          # e.g. /home/carl/ida-share/larp/<sha8>
IMAGE = os.environ.get("IDA_IMAGE", "game_scarlett_master.exe")
DB = f"{ROOT}/w{WORKER}/{IMAGE}.i64" if "--worker" in sys.argv else f"{ROOT}/{IMAGE}.i64"
OUT = f"{ROOT}/decomp"
Q = f"{ROOT}/queue"
NAMES_DIR = f"{ROOT}/inputs/names"   # analyst names: lines "0xEA name" (EA at IDA's image base)
SWEEP_MAX = int(os.environ.get("SWEEP_MAX", 40000))

os.makedirs(OUT, exist_ok=True); os.makedirs(Q, exist_ok=True)
idapro.open_database(DB, run_auto_analysis=False)
import ida_auto, ida_funcs, ida_hexrays, ida_name, idautils, ida_lines, idc
ida_auto.auto_wait()
ida_hexrays.init_hexrays_plugin()
# Default limit is 64 KB; engine routines can be far larger. Values are in KB.
ida_hexrays.change_hexrays_config("MAX_FUNCSIZE = 2048")

def log(*a):
    print(time.strftime("%H:%M:%S"), "w%d" % WORKER, *a, flush=True)

def setname(ea, name):
    name = re.sub(r"[^A-Za-z0-9_:$@?<>~]", "_", name)
    return ida_name.set_name(ea, name, ida_name.SN_NOWARN | ida_name.SN_NOCHECK | ida_name.SN_FORCE)

def apply_names():
    n = 0
    # Analyst names last, so they win.
    for f in sorted(glob.glob(f"{NAMES_DIR}/*.txt")):
        for line in open(f):
            p = line.split()
            if len(p) >= 2 and p[0].startswith("0x"):
                n += bool(setname(int(p[0], 16), p[1]))
    log("names applied", n)

def fname(ea):
    return ida_funcs.get_func_name(ea) or ("sub_%x" % ea)

def decompile(ea, force=False):
    f = ida_funcs.get_func(ea)
    start = f.start_ea if f else ea
    path = "%s/0x%x.c" % (OUT, start)
    if os.path.exists(path) and not force:
        alias(ea, start, path)
        return path, False
    if not f:
        body = "// no function at 0x%x in IDA\n" % ea
    else:
        callers = sorted({ida_funcs.get_func(x).start_ea for x in idautils.CodeRefsTo(start, 0) if ida_funcs.get_func(x)})
        callees = set()
        for item in idautils.FuncItems(start):
            for x in idautils.CodeRefsFrom(item, 0):
                g = ida_funcs.get_func(x)
                if g and g.start_ea != start:
                    callees.add(g.start_ea)
        hdr = "// IDA/Hex-Rays: %s @ 0x%x size %d\n// callers: %s\n// callees: %s\n" % (
            fname(start), start, f.end_ea - start,
            " ".join("0x%x:%s" % (c, fname(c)) for c in callers[:60]) or "-",
            " ".join("0x%x:%s" % (c, fname(c)) for c in sorted(callees)[:120]) or "-")
        t = time.time()
        try:
            hf = ida_hexrays.hexrays_failure_t()
            cf = ida_hexrays.decompile(start, hf)
            body = hdr + (str(cf) if cf else "// decompile failed: %s at 0x%x\n" % (hf.desc(), hf.errea))
        except Exception as e:
            body = hdr + "// decompile failed: %s\n" % e
        dt = time.time() - t
        if dt > 30:
            log("slow 0x%x %.0fs" % (start, dt))
    tmp = path + ".tmp"
    with open(tmp, "w") as fh:
        fh.write(body)
    os.chmod(tmp, 0o644)
    os.replace(tmp, path)
    alias(ea, start, path)
    return path, True

def alias(ea, start, path):
    # An address inside a function: link it to the function's file so the client finds it.
    a = "%s/0x%x.c" % (OUT, ea)
    if ea != start and not os.path.lexists(a):
        os.symlink(os.path.basename(path), a)

def handle(req):
    work = req[:-4] + ".work%d" % WORKER
    try:
        os.rename(req, work)  # atomic claim: another worker may have taken it
    except FileNotFoundError:
        return
    for line in open(work):
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        try:
            if s == "!names":
                apply_names()
            elif s == "!save":
                idapro.close_database(save=True)
                idapro.open_database(DB, run_auto_analysis=False)
                ida_hexrays.init_hexrays_plugin()
                log("saved")
            else:
                force = s.endswith(" force")
                decompile(int(s.split()[0], 16), force)
        except Exception:
            log("request error", s, traceback.format_exc().splitlines()[-1])
    done = req[:-4] + ".done"
    open(done, "w").close(); os.chmod(done, 0o666)
    os.remove(work)

def pending():
    return sorted(glob.glob(f"{Q}/*.req"), key=os.path.getmtime)

if "--names" in sys.argv:
    apply_names()

# Leftover claims of this worker belong to a run that died mid-request: retry them.
for w in glob.glob(f"{Q}/*.work{WORKER}"):
    os.replace(w, w[: w.rindex(".work")] + ".req")

sweep = sorted((f.end_ea - f.start_ea, f.start_ea) for f in map(ida_funcs.getn_func, range(ida_funcs.get_func_qty())))
sweep = [ea for size, ea in sweep if size <= SWEEP_MAX][WORKER::WORKERS]
log("daemon up; functions", ida_funcs.get_func_qty(), "sweep", len(sweep))
i = done_new = 0
while True:
    reqs = pending()
    if reqs:
        handle(reqs[0])
        continue
    if i < len(sweep):
        _, new = decompile(sweep[i]); i += 1; done_new += new
        if i % 2000 == 0:
            log("sweep", i, "/", len(sweep), "new", done_new)
        continue
    time.sleep(0.5)
