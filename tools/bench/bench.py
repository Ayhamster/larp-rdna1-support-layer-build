#!/usr/bin/env python3
"""larp bench: a queue of runs, a watcher for each, and a database of everything that happened.

    bench.py enqueue warm   [--gpu amd] [--profile release] [--timeout S]   run until pipelines are all made (front end)
    bench.py enqueue smoke  [...]                                           start, reach the menu, stop
    bench.py daemon                                                         run queued jobs (systemd --user: larp-bench)
    bench.py status                                                         daemon, current run (live state), queue
    bench.py runs [-n N]                                                    recent runs with the phases each reached
    bench.py show RUN                                                       one run: setup, phases, samples, errors, artifacts
    bench.py setups                                                         every setup and how often it ran, by outcome
    bench.py input 'press A' ...                                            pad steps into the current run (LARP_INPUT_CONTROL)
    bench.py stop                                                           end the current run (recorded as stopped by request)

Everything lives in work/bench/: bench.db (SQLite), status.json (the live state, rewritten each second),
beacon-<run>.json (larp's own state file, LARP_BEACON), daemon.log.

A setup is what makes runs comparable: runner, its build (BUILD.txt + sha256 of the exe), GPU, profile and the
switches. A run's state comes from larp's beacon (the title's own functions: in-game tick, render-phase
creation, frame posts; apps/larp/src/beacon.rs), never from frame rates. Numbers are only ever recorded with
the phase they were taken in.
"""
import argparse, hashlib, json, os, re, shutil, signal, sqlite3, subprocess, sys, time
from pathlib import Path

SRC = Path(__file__).resolve().parents[2]
ROOT = SRC.parent
WORK = Path(os.environ.get("LARP_WORK", ROOT / "work"))
BENCH = WORK / "bench"
MIN_FREE_GB = 20  # under this much free disk the daemon starts no job
DB = BENCH / "bench.db"
STATUS = BENCH / "status.json"
RUN_SH = SRC / "tools/linux/run.sh"
TRACY_BUILD = ROOT / "tools-src/tracy/build"

SCHEMA = """
CREATE TABLE IF NOT EXISTS setups(id INTEGER PRIMARY KEY, key TEXT UNIQUE, runner TEXT, build TEXT, exe_sha256 TEXT,
  profile TEXT, gpu TEXT, switches TEXT, created REAL);
CREATE TABLE IF NOT EXISTS jobs(id INTEGER PRIMARY KEY, kind TEXT, params TEXT, status TEXT, created REAL,
  started REAL, ended REAL, run_id INTEGER, note TEXT);
CREATE TABLE IF NOT EXISTS runs(id INTEGER PRIMARY KEY, job_id INTEGER, setup_id INTEGER, kind TEXT, started REAL,
  ended REAL, status TEXT, end_reason TEXT, exit_code INTEGER, log TEXT, max_phase TEXT, seq INTEGER);
CREATE TABLE IF NOT EXISTS phases(run_id INTEGER, t REAL, phase TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS samples(run_id INTEGER, t REAL, phase TEXT, data TEXT);
CREATE TABLE IF NOT EXISTS errors(run_id INTEGER, key TEXT, level TEXT, first_t REAL, last_t REAL, count INTEGER,
  text TEXT, PRIMARY KEY(run_id, key));
CREATE TABLE IF NOT EXISTS artifacts(run_id INTEGER, kind TEXT, path TEXT, t REAL);
CREATE TABLE IF NOT EXISTS notes(run_id INTEGER, t REAL, text TEXT);
"""
PHASE_ORDER = ["launched", "mapped", "starting", "front", "pipelines_done", "building", "in_game", "in_control", "route_done", "in_area"]
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def dist(a, b):
    return sum((x - y) ** 2 for x, y in zip(a, b)) ** 0.5


def db():
    BENCH.mkdir(parents=True, exist_ok=True)
    c = sqlite3.connect(DB, timeout=30, isolation_level=None)
    c.row_factory = sqlite3.Row
    c.execute("PRAGMA journal_mode=WAL")
    c.executescript(SCHEMA)
    cols = {r[1] for r in c.execute("PRAGMA table_info(runs)")}
    for col in ("cpu_governor", "amd_profile"):
        if col not in cols:
            c.execute(f"ALTER TABLE runs ADD COLUMN {col} TEXT")
    return c


# makwa's display is 1920x1080: no run may render, upscale or present above it (user rule). A run whose
# log shows an upscale, output or swap chain over 1920x1080, or a draw target wider than 1920, is invalid.
MAX_W, MAX_H = 1920, 1080
OUTPUT_SIZES = [
    re.compile(r"max_upscale=(\d+)x(\d+)"),
    re.compile(r"\bupscale=(\d+)x(\d+)"),
    re.compile(r"swap chain: .*?width=(\d+) height=(\d+)"),
]
DRAW_TARGETS = re.compile(r"\btargets \[([^\]]*)\]")


def over_1080p(line):
    """What in a log line goes over 1920x1080, or None."""
    for rx in OUTPUT_SIZES:
        for m in rx.finditer(line):
            w, h = int(m.group(1)), int(m.group(2))
            if w > MAX_W or h > MAX_H:
                return f"{m.group(0)}"
    if m := DRAW_TARGETS.search(line):
        for t in re.finditer(r"(\d+)x(\d+)( f\d+)?", m.group(1)):
            w, h = int(t.group(1)), int(t.group(2))
            # square targets are atlases, shadow maps and probes, not the screen
            if w > MAX_W and w != h:
                return f"draw target {t.group(0)}"
    if m := re.search(r"more than one plane.*?over=\[([^\]]*)\]", line):
        for t in re.finditer(r"\((\d+), (\d+)\)", m.group(1)):
            if int(t.group(1)) > MAX_W or int(t.group(2)) > MAX_H:
                return f"ui plane {t.group(1)}x{t.group(2)}"
    return None


# The title's legacy UI plane at 4K (RGBA8; builds before the legacy-UI-at-output change): recorded as
# diag-ui4k, the run goes on. Anything else over 1080p ends the run as invalid.
UI4K = {"draw target 3840x2160 f28", "ui plane 3840x2160"}


def sudo_write(path, value):
    subprocess.run(["sudo", "-n", "tee", str(path)], input=value, text=True, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, check=False, timeout=10)


def cpu_policies():
    return sorted(Path("/sys/devices/system/cpu/cpufreq").glob("policy*/scaling_governor"))


def amd_profile_file():
    for d in sorted(Path("/sys/class/drm").glob("card[0-9]*/device")):
        try:
            if (d / "vendor").read_text().strip() == "0x1002" and (d / "pp_power_profile_mode").exists():
                return d / "pp_power_profile_mode"
        except OSError:
            pass
    return None


def amd_profiles(path):
    """(index by name, the active profile's index) from pp_power_profile_mode."""
    names, active = {}, None
    for line in path.read_text().splitlines():
        if m := re.match(r"\s*(\d+)\s+([A-Z0-9_]+)\s*(\*?)", line):
            names[m.group(2)] = m.group(1)
            if m.group(3):
                active = m.group(1)
    return names, active


def winpath(p):
    return "Z:" + str(p).replace("/", "\\")


# The prison-start autosave every run starts from (Watch.clear_saves).
KEPT_SAVE = "SARC0015~"
YDOTOOL_SOCKET = f"/run/user/{os.getuid()}/.larp-bench-ydotool"


def bin_dir(profile):
    return WORK / f"bin-{profile}"


def program(profile):
    """The build folder's program: larp.exe, or vesper.exe in a folder without one (tools/linux/run.sh)."""
    d = bin_dir(profile)
    return d / "larp.exe" if (d / "larp.exe").exists() or not (d / "vesper.exe").exists() else d / "vesper.exe"


def sha_file(path, n=16):
    try:
        return hashlib.sha256(Path(path).read_bytes()).hexdigest()[:n]
    except OSError:
        return "missing"


SESSION_VARS = ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "HYPRLAND_INSTANCE_SIGNATURE", "DBUS_SESSION_BUS_ADDRESS",
                "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP")


def session_env():
    """The graphical session's variables, from the user manager (the session imports them at login). The daemon
    starts at boot (lingering), before any login, so its own environment has no display."""
    out = subprocess.run(["systemctl", "--user", "show-environment"], capture_output=True, text=True).stdout
    env = dict(l.split("=", 1) for l in out.splitlines() if "=" in l)
    return {k: env[k] for k in SESSION_VARS if k in env}


def session_up():
    """A graphical session is up: its Wayland socket exists."""
    e = session_env()
    rt = os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
    return bool(e.get("WAYLAND_DISPLAY")) and Path(rt, e["WAYLAND_DISPLAY"]).exists()


def fingerprint(p):
    """Everything that can change a run's result besides the title: larp's exe, the Vulkan driver run.sh selects
    (the library itself, by hash), vkd3d-proton and DXVK, Wine, and the switches."""
    env = dict(os.environ); env.update(p.get("env", {}))
    shell = (f'LARP_GPU={p["gpu"]}; . {SRC}/tools/linux/env.sh; '
             'icd="$LARP_TOOLS/mesa-larp/share/vulkan/icd.d/radeon_icd.x86_64.json"; '
             'if [ "$LARP_GPU" = amd ] && [ "${LARP_SYSTEM_MESA:-0}" != 1 ] && [ -f "$icd" ]; then echo "$icd"; '
             'elif [ "$LARP_GPU" = amd ]; then echo /usr/share/vulkan/icd.d/radeon_icd.x86_64.json; '
             'else echo /usr/share/vulkan/icd.d/nvidia_icd.json; fi; echo "$VKD3D_DIR"; echo "$DXVK_DIR"')
    icd, vkd3d, dxvk = subprocess.run(["bash", "-c", shell], env=env, capture_output=True, text=True).stdout.split("\n")[:3]
    try:
        lib = json.loads(Path(icd).read_text())["ICD"]["library_path"]
        if not lib.startswith("/"):
            lib = next((str(d / lib) for d in (Path("/usr/lib"), Path("/usr/lib64")) if (d / lib).exists()), lib)
    except (OSError, ValueError, KeyError):
        lib = "?"
    wine = subprocess.run(["wine", "--version"], capture_output=True, text=True).stdout.strip()
    exe = program(p["profile"])
    return {
        "larp_exe": sha_file(exe, 64), "vk_icd": icd, "vk_driver": f"{lib}@{sha_file(lib)}",
        "vkd3d": sha_file(Path(vkd3d) / "d3d12core.dll"), "dxvk": sha_file(Path(dxvk) / "dxgi.dll"), "wine": wine,
        "switches": p.get("env", {}), "args": p.get("args", []),
    }


def setup_for(c, p):
    fp = fingerprint(p)
    build = (bin_dir(p["profile"]) / "BUILD.txt").read_text().strip() if (bin_dir(p["profile"]) / "BUILD.txt").exists() else "?"
    switches = json.dumps(fp, sort_keys=True)
    key = hashlib.sha256(json.dumps(["larp", p["profile"], p["gpu"], switches]).encode()).hexdigest()[:16]
    c.execute("INSERT OR IGNORE INTO setups(key,runner,build,exe_sha256,profile,gpu,switches,created) VALUES(?,?,?,?,?,?,?,?)",
              (key, "larp", build, fp["larp_exe"], p["profile"], p["gpu"], switches, time.time()))
    return c.execute("SELECT id FROM setups WHERE key=?", (key,)).fetchone()[0]


class Watch:
    """One run: launches it, follows its log and beacon, records phases/samples/errors, decides when it ends."""

    def __init__(self, c, job):
        self.c, self.job = c, job
        self.p = json.loads(job["params"])
        self.kind = job["kind"]
        setup = setup_for(c, self.p)
        seq = c.execute("SELECT COUNT(*) FROM runs WHERE setup_id=?", (setup,)).fetchone()[0] + 1
        cur = c.execute("INSERT INTO runs(job_id,setup_id,kind,started,status,seq,max_phase) VALUES(?,?,?,?,?,?,?)",
                        (job["id"], setup, self.kind, time.time(), "running", seq, "launched"))
        self.run = cur.lastrowid
        self.setup, self.seq = setup, seq
        c.execute("UPDATE jobs SET run_id=? WHERE id=?", (self.run, job["id"]))
        self.beacon = BENCH / f"beacon-{self.run}.json"
        self.control = BENCH / f"input-{self.run}.txt"
        self.control.touch()
        self.t0 = time.time()
        self.phase = None
        self.max_phase = "launched"
        self.log = None
        self.log_pos = 0
        self.last_beacon_t = None
        self.last_beacon_change = time.time()
        self.pipelines_zero_since = None
        self.state = {}
        self.goal_since = None
        self.last_press = 0.0
        self.over = None
        self.ui4k = False
        self.tuned = []

    def mark(self, phase, detail=""):
        t = time.time() - self.t0
        self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, t, phase, detail))
        if phase in PHASE_ORDER and PHASE_ORDER.index(phase) > PHASE_ORDER.index(self.max_phase):
            self.max_phase = phase
            self.c.execute("UPDATE runs SET max_phase=? WHERE id=?", (phase, self.run))
        log(f"run {self.run}: {phase} {detail}")

    def error(self, level, text):
        key = re.sub(r"0x[0-9a-f]+|[0-9a-f]{16,}|\d+(\.\d+)?", "#", text)[:300]
        t = time.time() - self.t0
        self.c.execute("""INSERT INTO errors VALUES(?,?,?,?,?,1,?) ON CONFLICT(run_id,key)
                          DO UPDATE SET count=count+1,last_t=excluded.last_t""", (self.run, key, level, t, t, text[:2000]))

    def tune(self):
        """For the run: CPU governor performance; on AMD runs, amdgpu's 3D_FULL_SCREEN power profile.
        What was set is put back by untune()."""
        if self.kind == "timed" and self.p.get("keys"):
            Path(YDOTOOL_SOCKET).unlink(missing_ok=True)
            self.ydotoold = subprocess.Popen(["ydotoold", "--socket-path", YDOTOOL_SOCKET, "--socket-own",
                                              f"{os.getuid()}:{os.getgid()}"],
                                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        old = {p: p.read_text().strip() for p in cpu_policies()}
        for p in old:
            sudo_write(p, "performance")
        self.tuned += [(p, v) for p, v in old.items()]
        gov = ",".join(sorted({p.read_text().strip() for p in old})) or "?"
        prof = None
        if self.p["gpu"] == "amd" and (f := amd_profile_file()):
            names, active = amd_profiles(f)
            if "3D_FULL_SCREEN" in names:
                sudo_write(f, names["3D_FULL_SCREEN"])
                if active is not None:
                    self.tuned.append((f, active))
            names, active = amd_profiles(f)
            prof = next((n for n, i in names.items() if i == active), "?")
        self.c.execute("UPDATE runs SET cpu_governor=?,amd_profile=? WHERE id=?", (gov, prof, self.run))
        self.mark("tuned", f"cpu governor {gov}; amd power profile {prof or 'untouched (NVIDIA run)'}")

    def untune(self):
        if getattr(self, "ydotoold", None) is not None:
            self.ydotoold.terminate()
            self.ydotoold = None
        for path, value in reversed(self.tuned):
            sudo_write(path, value)
        self.tuned = []

    def clear_saves(self, env):
        """Every run starts from the same save: the autosave a new game makes as the prison sequence begins
        (SARC0015; one dialogue to skip from there). Any other story save (the user's own, SARC0000 and up) is
        moved out of the run's data folder to work/save-backup-bench/run-<N>/ (user, 2026-12-09)."""
        d = env.get("LARP_DATA_DIR")
        data = Path(d[2:].replace("\\", "/")) if d and d[:2].upper() == "Z:" else WORK / "data"
        moved = []
        for s in data.glob("*/saves/*/*/SARC*"):
            if s.name.startswith(KEPT_SAVE):
                continue
            dest = WORK / "save-backup-bench" / f"run-{self.run}" / s.relative_to(data)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.move(str(s), str(dest))
            moved.append(s.name)
        kept = [s.name for s in data.glob(f"*/saves/*/*/{KEPT_SAVE}*")]
        self.mark("saves", f"{data}: kept {', '.join(kept) or 'NO prison-start autosave'}; moved {', '.join(moved) or 'nothing'} out")

    def start(self):
        env = dict(os.environ)
        env.update(session_env())
        env.update(self.p.get("env", {}))
        self.clear_saves(env)
        if (bin_dir(self.p["profile"]) / "meshemu" / "tools" / "meshemu-conv.exe").exists():
            # pascal-gtx10's pack: its launcher runs the meshemu "corner" conversion before every launch.
            r = subprocess.run([str(Path(__file__).with_name("meshemu-corner.sh")), str(bin_dir(self.p["profile"]))],
                               capture_output=True, text=True, timeout=3600)
            self.mark("meshemu", (r.stdout.strip().splitlines() or ["?"])[-1][:300])
        env["LARP_BEACON"] = winpath(self.beacon)
        env["LARP_INPUT_CONTROL"] = winpath(self.control)
        env.setdefault("LARP_ROUTE", "watch")  # the control gate in the beacon, on every run
        if self.p.get("rgp_at") is not None:
            self.rgp_trigger = BENCH / f"rgp-trigger-{self.run}"
            self.rgp_trigger.unlink(missing_ok=True)
            env["MESA_VK_TRACE"] = "rgp"
            env["MESA_VK_TRACE_TRIGGER"] = str(self.rgp_trigger)
        if self.kind == "replay":
            # A recorded route (work/bench/record-prison.sh) played from the control anchor; the run holds
            # until its last step has played (+3 s).
            script = Path(self.p.get("script") or BENCH / "prison-replay.txt")
            env["LARP_INPUT_SCRIPT"] = winpath(script)
            self.replay_len = replay_length(script)
            self.p["hold"] = self.replay_len + 3
            self.mark("replay", f"{script.name}: {self.replay_len:.1f} s from the anchor")
        # Frames on demand (a file named `now`): proof of the game's state at each change of it.
        self.cap = BENCH / f"cap-{self.run}"
        self.cap.mkdir(exist_ok=True)
        env["LARP_CAPTURE"] = winpath(self.cap)
        if not self.p.get("dumps"):  # dumps: each shot also writes the frame's ops and targets (a diag build)
            env["LARP_CAPTURE_FRAME_ONLY"] = "1"
        if env.get("LARP_ROUTE") != "watch":
            self.go_file = BENCH / f"go-{self.run}"
            env["LARP_ROUTE_GO"] = winpath(self.go_file)
            # where the player is, 4 times a second (route.rs `track`): shows a run that left its route
            env.setdefault("LARP_ROUTE_TRACK", winpath(self.cap / "track.csv"))
            self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "track", str(self.cap / "track.csv"), time.time()))
        args = [str(RUN_SH), "--profile", self.p["profile"], "--gpu", self.p["gpu"]] + self.p.get("args", [])
        self.proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                     start_new_session=True)
        # run.sh prints "log: <path>" first.
        for _ in range(50):
            line = self.proc.stdout.readline()
            m = re.match(r"log: (\S+)", line or "")
            if m:
                self.log = Path(m.group(1))
                self.c.execute("UPDATE runs SET log=? WHERE id=?", (str(self.log), self.run))
                self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "log", str(self.log), time.time()))
                break
        self.mark("launched", " ".join(args))

    def read_log(self):
        if not self.log or not self.log.exists():
            return
        with open(self.log, errors="replace") as f:
            f.seek(self.log_pos)
            data = f.read()
            self.log_pos = f.tell()
        # One transaction per pass: a crash dump of 100k+ error lines took 15 min as autocommits.
        self.c.execute("BEGIN")
        try:
            self.scan_log(data)
        finally:
            self.c.execute("COMMIT")

    def scan_log(self, data):
        for line in data.splitlines():
            line = ANSI.sub("", line)
            if self.over is None and (what := over_1080p(line)):
                if what.startswith("draw target") and what not in UI4K:
                    # the title's own off-screen renders (atlases, 1440p menu images): noted, not fatal;
                    # larp's output, upscaler and swap chain sizes stay strict
                    if what not in getattr(self, "noted_targets", set()):
                        self.noted_targets = getattr(self, "noted_targets", set()) | {what}
                        self.mark("note", f"title draw target over 1080p: {what}")
                elif what in UI4K:
                    if not self.ui4k:
                        self.ui4k = True
                        self.mark("diag_ui4k", what)
                else:
                    self.over = what
                    self.mark("over_1080p", what)
            if line.startswith("mapped at"):
                self.mark("mapped", line.split(None, 2)[2])
            elif " WARN " in line or ":warn:" in line or line.startswith("warn:"):
                self.error("warn", line)
            elif " ERROR " in line or ":err:" in line or "panic" in line or line.startswith("err:"):
                self.error("error", line)
            elif m := re.search(r"([\d.]+) fps, ([\d.]+) ms/frame", line):
                # larp's 5-second host report: kept with the phase it was taken in, never as a result by itself.
                self.c.execute("INSERT INTO samples VALUES(?,?,?,?)", (self.run, time.time() - self.t0, self.phase or "?",
                               json.dumps({"host_report": line[line.find(m.group(0)):][:400]})))

    def read_beacon(self):
        try:
            b = json.loads(self.beacon.read_text())
        except (OSError, ValueError):
            return
        if b.get("t") != self.last_beacon_t:
            self.last_beacon_t = b.get("t")
            self.last_beacon_change = time.time()
        self.state = b
        ph = b["phase"]
        pl = b["pipelines"]
        busy = pl["making"] + pl["queued"]
        if ph != self.phase:
            self.mark(ph, f"ticks {b['ticks']} frames {b['frames']} pipelines making {pl['making']} queued {pl['queued']}")
            self.phase = ph
        if busy == 0 and ph in ("front", "in_game"):
            if self.pipelines_zero_since is None:
                self.pipelines_zero_since = time.time()
            elif time.time() - self.pipelines_zero_since > 30 and self.max_phase in ("front",):
                self.mark("pipelines_done", f"made {pl['made']} loaded {pl['loaded']}, nothing queued for 30 s")
        else:
            self.pipelines_zero_since = None
        self.route_step(b)
        self.collect_shots()
        r = b.get("route") or {}
        # a second frame late in each hold (the hold itself is measured: not at its start)
        if r.get("stage") == "hold" and 40 < r.get("for", 0) < 42 and getattr(self, "late_shot", None) != r.get("spot"):
            self.late_shot = r.get("spot")
            self.shot(f"{r['spot']}-hold-late")
        self.c.execute("INSERT INTO samples VALUES(?,?,?,?)", (self.run, time.time() - self.t0, ph, json.dumps(b)))

    def shot(self, label):
        """Asks larp for a frame (LARP_CAPTURE's `now`); the next new frame-*.png is named after `label`."""
        cap = getattr(self, "cap", None)
        if not cap:
            return
        if self.p.get("dumps") and not re.fullmatch(r"c\d+", label):
            # a full dump stalls the game for seconds while a replay's input runs on: only the frames the
            # replay asked for (c<seconds>), none of the state shots before them
            return
        (cap / "now").touch()
        self.pending_shots = getattr(self, "pending_shots", []) + [(label, time.time())]

    def collect_shots(self):
        """Names the frames larp wrote for each request, in order, and records them as artifacts."""
        cap = getattr(self, "cap", None)
        if not cap or not getattr(self, "pending_shots", None):
            return
        seen = getattr(self, "shots_seen", set())
        def asked(p):  # larp also saves every power-of-two frame; those are not answers to `now`
            n = p.stem.split("-")[1]  # frame-<n>.png only: a full dump's targets are frame-<n>-<i>-....png
            return re.fullmatch(r"frame-\d+", p.stem) and int(n) & (int(n) - 1) != 0
        new = sorted((p for p in cap.glob("frame-*.png") if p.name not in seen and asked(p)
                      and p.stat().st_mtime >= self.pending_shots[0][1] - 1), key=lambda p: p.stat().st_mtime)
        for p in new:
            if not self.pending_shots:
                break
            label, _ = self.pending_shots.pop(0)
            target = cap / f"{len(seen):02d}-{label}.png"
            ops = p.with_name(p.stem + "-ops.txt")
            if self.p.get("dumps") and ops.exists():
                # the frame's ops (a dump: LARP_CAPTURE_FRAME_ONLY off), for framereport.py --ops
                d = WORK / "profiles" / f"ops-run{self.run}"
                d.mkdir(parents=True, exist_ok=True)
                shutil.copy(ops, d / f"frame-{label}-ops.txt")
                self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "ops", str(d / f"frame-{label}-ops.txt"), time.time()))
            p.rename(target)
            seen.add(target.name)
            self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "shot", str(target), time.time()))
            self.mark("shot", f"{label}: {target}")
        self.shots_seen = seen

    def route_step(self, b):
        """Follows the beacon's `route`: marks each spot's stage, `route_done` at the end, a failure."""
        r = b.get("route")
        if not r:
            return
        key = (r.get("state"), r.get("spot"), r.get("stage"))
        if key == getattr(self, "route_key", None):
            return
        self.route_key = key
        state = r.get("state")
        if r.get("spot") is not None:
            self.mark("spot", f"{r['spot']} {r.get('stage')} (lap {r.get('laps', 0)}, route {state})")
            self.shot(f"{r['spot']}-{r.get('stage')}")
        else:
            self.mark("route", state)
        if r.get("stage") == "done":
            self.mark("route_done", f"every spot held")
        elif state in ("failed", "failed_after_setup", "stopped"):
            self.route_failed = f"route {state} (see the log's bench route lines)"

    def done_reason(self):
        """Why the run should end now, or None."""
        elapsed = time.time() - self.t0
        if self.proc.poll() is not None:
            return "exited"
        if (BENCH / f"stop-{self.run}").exists():
            return "stopped by request"
        if elapsed > self.p.get("timeout", 1800):
            return "timeout"
        if self.kind == "timed":
            return "reached timed" if elapsed >= self.p.get("hold", 1200) else None
        if self.last_beacon_t is not None and time.time() - self.last_beacon_change > 120:
            return "hung (beacon not updated for 120 s)"
        if self.last_beacon_t is None and elapsed > 300:
            return "no beacon after 300 s"
        if getattr(self, "route_failed", None):
            return self.route_failed
        goal = self.p.get("until")
        if goal and goal in PHASE_ORDER and PHASE_ORDER.index(self.max_phase) >= PHASE_ORDER.index(goal):
            if self.goal_since is None:
                self.goal_since = time.time()
                self.mark("goal", f"reached {goal}; holding {self.p.get('hold', 0)} s")
            if time.time() - self.goal_since >= self.p.get("hold", 0):
                return f"reached {goal}"
        return None

    def send(self, *steps):
        with open(self.control, "a") as f:
            for st in steps:
                f.write(st + "\n")

    def skip_step(self, ms=3000):
        """The press that skips a cutscene or confirms the front end: pad A, or with the job's `keyboard`
        (a keyboard-and-mouse replay, LARP_INPUT_SCRIPT) Enter (confirm = A), so no pad gets connected."""
        return f"keypress 13 {ms}" if self.p.get("keyboard") else f"press A {ms}"

    def control_step(self):
        """In game: hold A to skip the prologue, then prove the player is controllable (the left stick, the
        pad's D, moves the focus well beyond its drift without input) and mark `in_control`. After that,
        with `turn`, walk right/stop every 3 s (the 1080 Ti's Xid 13 came on turning)."""
        b = self.state
        if not b or b.get("phase") != "in_game" or not b.get("focus"):
            return
        now, pos = time.time(), b["focus"]
        gate = (b.get("route") or {}).get("control")
        if gate is not None and PHASE_ORDER.index(self.max_phase) < PHASE_ORDER.index("in_control"):
            # The game's own state (route.rs's control gate): player control on, playing, the gameplay
            # camera, faded in, no loading screen, no switch, for 5 s. Until then hold A (skips cutscenes).
            if gate.get("bits") != getattr(self, "shot_bits", None):
                self.shot_bits = gate.get("bits")
                self.shot(f"gate-{gate.get('bits')}")
            if gate.get("ok") and gate.get("for", 0) >= 5:
                self.shot("in_control")
                self.mark("in_control", f"the game says so: control bits {gate.get('bits')} for {gate.get('for')} s; focus {pos}")
                self.control_since = now
                if getattr(self, "go_file", None):
                    self.go_file.touch()
                    self.mark("route_go", "the route may begin")
            elif not gate.get("ok") and now - getattr(self, "skip_at", 0) >= 10:
                self.skip_at = now
                self.send(self.skip_step())
                if gate.get("bits") != getattr(self, "gate_bits", None):
                    self.gate_bits = gate.get("bits")
                    self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, now - self.t0, "probe",
                                   f"not controllable yet: control bits {gate.get('bits')} (need 4|8|16|32); holding A"))
            return
        if self.max_phase != "in_control" and PHASE_ORDER.index(self.max_phase) < PHASE_ORDER.index("in_control"):
            pr = getattr(self, "probe", None)
            if pr is None:  # skip whatever plays (hold A 3 s), then wait 4 s and probe
                self.send(self.skip_step())
                self.probe = {"step": "skip", "t": now}
            elif pr["step"] == "skip" and now - pr["t"] >= 7:
                pr.update(step="idle", t=now, p0=pos)
            elif pr["step"] == "idle" and now - pr["t"] >= 2:
                pr.update(step="move", t=now, drift=dist(pos, pr["p0"]), p1=pos)
                self.send("stick l 1 0")
            elif pr["step"] == "move" and now - pr["t"] >= 2:
                self.send("stick l 0 0")
                moved, drift = dist(pos, pr["p1"]), pr["drift"]
                tries = pr.get("tries", 0) + 1
                if moved >= max(0.5, 3 * drift):
                    self.mark("in_control", f"moved {moved:.2f} m with the stick vs {drift:.2f} m without; focus {pos} (try {tries})")
                    self.control_since = now
                    if getattr(self, "go_file", None):
                        self.go_file.touch()
                        self.mark("route_go", "the route may begin")
                else:
                    self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, now - self.t0, "probe",
                                   f"not controllable yet: moved {moved:.2f} m vs drift {drift:.2f} m (try {tries})"))
                    self.probe = {"step": "skip", "t": now - 7 if tries % 3 else now, "tries": tries}
                    if tries % 3 == 0:
                        self.send(self.skip_step())
            return
        r = b.get("route") or {}
        if r.get("stage") == "walk":
            # the same walk every time, by the stage's own clock: forward 4 s, right 2 s, forward 4 s, stop
            t = r.get("for", 0)
            want = "stick l 0 1" if t < 4 or 6 <= t < 10 else "stick l 1 0" if t < 6 else "stick l 0 0"
            if want != getattr(self, "walk_input", None):
                self.walk_input = want
                self.send(want)
            return
        if getattr(self, "walk_input", None) not in (None, "stick l 0 0"):
            self.walk_input = "stick l 0 0"
            self.send("stick l 0 0")
        if self.p.get("turn") and not getattr(self, "go", None):
            step = int(now // 3) % 2
            if step != getattr(self, "turn_step", None):
                self.turn_step = step
                self.send(["stick l 1 0", "stick l 0 0"][step])

    def replay_step(self):
        """A replay: Tracy from the moment the control gate is open (so the anchor's c0 is in the capture),
        for the whole replay; and frames (`shots`: seconds from the anchor) along it."""
        if self.kind != "replay" or not self.state:
            return
        gate = (self.state.get("route") or {}).get("control") or {}
        if self.p.get("tracy") and gate.get("ok") and not getattr(self, "tracy_proc", None):
            out = WORK / "profiles" / f"tracy-run{self.run}.tracy"
            out.parent.mkdir(exist_ok=True)
            secs = int(getattr(self, "replay_len", 60)) + 10
            self.tracy_out = out
            self.tracy_proc = subprocess.Popen(
                [str(TRACY_BUILD / "capture/tracy-capture"), "-a", "127.0.0.1", "-o", str(out), "-f", "-s", str(secs)],
                stdout=open(out.with_suffix(".capture.log"), "w"), stderr=subprocess.STDOUT)
            self.mark("tracy", f"capture {secs} s to {out.name}")
        since = getattr(self, "control_since", None)
        if since is None:
            return
        if self.p.get("rgp_at") is not None and not getattr(self, "rgp_touched", False) \
                and time.time() - since >= float(self.p["rgp_at"]):
            # RADV's trace trigger (MESA_VK_TRACE=rgp): the next present starts a one-frame thread trace,
            # written to /tmp/<exe>_<date>.rgp
            Path(self.rgp_trigger).touch()
            self.rgp_touched = True
            self.mark("rgp", f"trace triggered at c{self.p['rgp_at']}")
            self.shot(f"rgp-c{self.p['rgp_at']}")
        done = getattr(self, "replay_shots", set())
        for at in self.p.get("shots", []):
            if at not in done and time.time() - since >= at:
                done.add(at)
                self.shot(f"c{at:02d}")
        self.replay_shots = done

    def route_profile_step(self):
        """A spots route with `tracy`: a Tracy capture of each spot from its hold's start, for `spot_secs` (its
        hold and walk), to tracy-run<N>-<spot>.tracy. With `rgp_at`: one RGP trace of each spot, `rgp_at`
        seconds into its hold (named after the spot at the end, `replay_finish`)."""
        if self.kind != "route" or not self.state:
            return
        r = self.state.get("route") or {}
        spot, stage = r.get("spot"), r.get("stage")
        name = f"{r.get('laps', 0)}-{spot}" if r.get("laps") else str(spot)
        captures = getattr(self, "route_tracy", [])
        # A spot's capture is its hold only: the hold is timed on the game's clock (route.rs `GameInstant`),
        # so its length in seconds follows the frame rate; tracy-capture saves and ends on SIGINT.
        proc = getattr(self, "tracy_proc", None)
        if (captures and proc and proc.poll() is None and getattr(self, "tracy_ended", None) is not proc
                and (stage != "hold" or captures[-1][0] != name)):
            proc.send_signal(signal.SIGINT)  # once: a second SIGINT may end it unsaved
            self.tracy_ended = proc
            self.mark("tracy", f"{captures[-1][0]}: capture ended with its hold")
        if spot is None or stage != "hold":
            return
        if self.p.get("tracy") and name not in [n for n, _, _ in captures]:
            proc = getattr(self, "tracy_proc", None)
            if proc and proc.poll() is None:  # the last spot's capture still running: Tracy takes one at a time
                proc.terminate()
                try:
                    proc.wait(30)
                except subprocess.TimeoutExpired:
                    proc.kill()
            out = WORK / "profiles" / f"tracy-run{self.run}-{name}.tracy"
            out.parent.mkdir(exist_ok=True)
            secs = int(self.p.get("spot_secs", 120))  # a cap: the capture ends with the hold (above)
            self.tracy_proc = subprocess.Popen(
                [str(TRACY_BUILD / "capture/tracy-capture"), "-a", "127.0.0.1", "-o", str(out), "-f", "-s", str(secs)],
                stdout=open(out.with_suffix(".capture.log"), "w"), stderr=subprocess.STDOUT)
            captures.append((name, out, self.tracy_proc))
            self.route_tracy = captures
            self.mark("tracy", f"{name}: capture {secs} s to {out.name}")
        traced = getattr(self, "rgp_spots", [])
        if self.p.get("rgp_at") is not None and name not in traced and r.get("for", 0) >= float(self.p["rgp_at"]):
            Path(self.rgp_trigger).touch()
            traced.append(name)
            self.rgp_spots = traced
            self.mark("rgp", f"{name}: trace triggered {self.p['rgp_at']} s into the hold")
            self.shot(f"{spot}-rgp")

    def track_check(self):
        """A route run's track (route.rs `track`) against its spots (trackcheck.py): the spots whose hold left
        its place (the story pulling the player back to the prison, a fall), as "underpass from 26.6 s of
        its hold"; their numbers are of somewhere else. The report goes beside the track."""
        track = getattr(self, "cap", None) and self.cap / "track.csv"
        spots = (self.p.get("env") or {}).get("LARP_ROUTE_SPOTS")
        if not track or not track.exists() or not spots:
            return ""
        spots = Path(spots.replace("Z:", "").replace("\\", "/"))
        r = subprocess.run([sys.executable, str(Path(__file__).with_name("trackcheck.py")), str(track), str(spots)],
                           capture_output=True, text=True)
        (self.cap / "trackcheck.txt").write_text(r.stdout + r.stderr)
        self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "trackcheck", str(self.cap / "trackcheck.txt"), time.time()))
        off = []
        for line in r.stdout.splitlines():
            if "HOLD OFF ITS SPOT" in line:
                f = line.split()
                # "  292.2-  331.8 s  spot_hold    underpass  from spot: ..."
                start, spot = float(f[0].rstrip("-")), f[4]
                # the first line of that hold away from the spot (over 15 m)
                left = next((float(x[0]) for x in self.track_rows(track) if x[2] == "spot_hold" and x[3] == spot
                             and x[7] > 15), start)
                off.append(f"{spot} from {left - start:.1f} s of its hold")
        if off:
            self.c.execute("INSERT INTO notes VALUES(?,?,?)", (self.run, time.time() - self.t0,
                           "OFF SPOT (see trackcheck.txt): " + ", ".join(off) + "; those spots' numbers are not of the spot"))
        return ", ".join(off)

    @staticmethod
    def track_rows(track):
        """(secs, frame, phase, spot, x, y, z, metres from the spot named by the row) for each line."""
        import csv as _csv
        import math as _math
        spots = {}
        rows = list(_csv.DictReader(open(track)))
        for r in rows:
            if r["phase"] == "spot_ground" and r["spot"] not in spots:
                spots[r["spot"]] = (float(r["x"]), float(r["y"]))
        for r in rows:
            try:
                x, y = float(r["x"]), float(r["y"])
            except ValueError:
                continue
            d = _math.dist(spots[r["spot"]], (x, y)) if r["spot"] in spots else 0.0
            yield (r["secs"], r["frame"], r["phase"], r["spot"], x, y, float(r["z"]), d)

    def export_tracy(self, out):
        """A capture's exports (events, GPU zones, self times) and its frame report."""
        if not out.exists():
            self.mark("tracy", f"no capture written ({out.name})")
            return
        exe = str(TRACY_BUILD / "csvexport/tracy-csvexport")
        for suffix, flags in ((".events.csv", ["-u", "-p"]), (".gpu.csv", ["-g"]), (".self.csv", ["-e"])):
            with open(out.with_suffix(suffix), "w") as f:
                subprocess.run([exe, *flags, str(out)], stdout=f, stderr=subprocess.DEVNULL, check=False)
            self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "tracy" + suffix, str(out.with_suffix(suffix)), time.time()))
        base = out.with_suffix("")
        ops = WORK / "profiles" / f"ops-run{self.run}"
        with open(base.with_suffix(".report.txt"), "w") as f:
            subprocess.run([sys.executable, str(Path(__file__).with_name("framereport.py")), str(base),
                            *(["--ops", str(ops)] if ops.is_dir() else [])], stdout=f, stderr=subprocess.STDOUT, check=False)
        self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "report", str(base.with_suffix(".report.txt")), time.time()))
        self.mark("tracy", f"exported {out.name}; report {base.with_suffix('.report.txt').name}")

    def replay_finish(self):
        """After a replay with Tracy: the capture's end, and its exports for tools/bench/framereport.py.
        With an RGP trace: the .rgp RADV wrote, moved to work/profiles."""
        if self.p.get("rgp_at") is not None:
            made = sorted((p for p in Path("/tmp").glob("*.rgp") if p.stat().st_mtime >= self.t0), key=lambda p: p.stat().st_mtime)
            spots = getattr(self, "rgp_spots", [])
            for i, p in enumerate(made):
                tag = f"-{spots[i]}" if i < len(spots) else f"-{i}" if i else ""
                out = WORK / "profiles" / f"rgp-run{self.run}{tag}.rgp"
                shutil.move(str(p), out)
                self.c.execute("INSERT INTO artifacts VALUES(?,?,?,?)", (self.run, "rgp", str(out), time.time()))
                self.mark("rgp", f"{out.name} ({out.stat().st_size >> 20} MB)")
            if not made:
                self.mark("rgp", "no .rgp written")
        for _, out, proc in getattr(self, "route_tracy", []):  # a spots route: a capture a spot
            try:
                proc.wait(120)
            except subprocess.TimeoutExpired:
                proc.kill()
            self.export_tracy(out)
        if self.kind == "route":
            return
        proc = getattr(self, "tracy_proc", None)
        if not proc:
            return
        try:
            proc.wait(120)
        except subprocess.TimeoutExpired:
            proc.kill()
        self.export_tracy(self.tracy_out)

    def focused_class(self):
        """The class of the window that has keyboard focus (Hyprland), or None."""
        try:
            r = subprocess.run(["hyprctl", "activewindow", "-j"], capture_output=True, text=True, timeout=5,
                               env={**os.environ, **session_env()})
            return json.loads(r.stdout).get("class")
        except (subprocess.SubprocessError, ValueError, OSError):
            return None

    def timed_keys(self):
        """A `timed` run's key presses, by the clock from launch (no state to go by)."""
        elapsed = time.time() - self.t0
        for i, (a, b, every, code) in enumerate(self.p.get("keys", [])):
            last = getattr(self, "key_last", {}).get(i, 0)
            if a <= elapsed <= b and elapsed - last >= every:
                self.key_last = getattr(self, "key_last", {}); self.key_last[i] = elapsed
                # ydotool types into whatever has focus: only into the game's own window (Wine names it after
                # the program), never a terminal or anything else on the desktop. Focus is never moved.
                focus = self.focused_class()
                if focus not in ("larp.exe", "vesper.exe"):
                    self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, elapsed, "input",
                                   f"key {code} skipped: focus is {focus!r}, not the game"))
                    continue
                r = subprocess.run(["ydotool", "key", f"{code}:1", f"{code}:0"], capture_output=True, text=True,
                                   env={**os.environ, "YDOTOOL_SOCKET": YDOTOOL_SOCKET})
                self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, elapsed, "input",
                               f"key {code} (timed){'' if r.returncode == 0 else ' FAILED: ' + r.stderr.strip()[:80]}"))

    def drive(self):
        """Input the run's kind asks for, decided from the beacon's state only."""
        if self.kind == "timed":
            self.timed_keys()
            return
        self.control_step()
        self.replay_step()
        self.route_profile_step()
        if self.p.get("drive") != "enter_game" or not self.state:
            return
        b = self.state
        busy = b["pipelines"]["making"] + b["pipelines"]["queued"]
        # A larp that ends its hold before every pipeline is made (LARP_HOLD_DRAWN_ONLY) says so: enter
        # 10 s after its release, the rest being made beside the title.
        pl = b["pipelines"]
        if pl.get("held") is False and pl["made"] + pl["loaded"] > 0 and busy > 0:
            self.released_since = getattr(self, "released_since", None) or time.time()
        else:
            self.released_since = None
        released = self.released_since is not None and time.time() - self.released_since >= 10
        idle_for = time.time() - self.pipelines_zero_since if self.pipelines_zero_since else 0
        if b["phase"] == "front" and not getattr(self, "front_since", None):
            self.front_since = time.time()
        # front_wait: enter after that long in the front end even with pipelines still being made (a card
        # that compiles slowly); the run's drops then include draws whose pipeline was not made yet.
        waited = self.p.get("front_wait") and getattr(self, "front_since", None) \
            and time.time() - self.front_since >= float(self.p["front_wait"])
        if b["phase"] == "front" and b["sessions"] == 0 and (busy == 0 and idle_for >= 10 or waited or released) \
                and time.time() - self.last_press >= 4:
            with open(self.control, "a") as f:
                f.write(self.skip_step(150) + "\n")
            self.last_press = time.time()
            self.c.execute("INSERT INTO phases VALUES(?,?,?,?)", (self.run, time.time() - self.t0, "input", "press A (enter_game)"))

    def write_status(self):
        st = {"t": time.time(), "daemon_pid": os.getpid(), "job": self.job["id"], "run": self.run, "setup": self.setup,
              "seq_in_setup": self.seq, "kind": self.kind, "elapsed_s": round(time.time() - self.t0, 1),
              "phase": self.phase, "max_phase": self.max_phase, "beacon": self.state, "log": str(self.log),
              "control": str(self.control)}
        tmp = STATUS.with_suffix(".tmp")
        tmp.write_text(json.dumps(st, indent=1))
        tmp.replace(STATUS)

    def stop(self):
        if self.proc.poll() is None:
            for sig, wait in ((signal.SIGINT, 20), (signal.SIGTERM, 10), (signal.SIGKILL, 5)):
                try:
                    os.killpg(self.proc.pid, sig)
                except ProcessLookupError:
                    break
                try:
                    self.proc.wait(wait)
                    break
                except subprocess.TimeoutExpired:
                    pass
        # Wine leaves its server; the title's process is ours to end if it outlived run.sh.
        subprocess.run(["pkill", "-f", r"bin-[^/ ]+/(larp|vesper)\.exe"], check=False)

    def x_display_event(self):
        try:
            with open(self.log or "", "rb") as f:
                f.seek(0, 2); f.seek(max(0, f.tell() - 8192))
                tail = f.read().decode(errors="replace")
        except OSError:
            return False
        return "X Error of failed request" in tail and "RANDR" in tail

    def card_clocks(self):
        """Every 10 s on an NVIDIA run, the card's power state and clocks as a sample ("nv"), so a
        run whose card sat throttled (P8, a power cap) is never taken for a measurement."""
        if self.p.get("gpu") != "nvidia" or time.time() - getattr(self, "nv_last", 0) < 10:
            return
        self.nv_last = time.time()
        q = "pstate,clocks.gr,clocks.mem,utilization.gpu,power.draw,clocks_throttle_reasons.active"
        try:
            r = subprocess.run(["sudo", "-n", "nvidia-smi", f"--query-gpu={q}", "--format=csv,noheader,nounits"],
                               capture_output=True, text=True, timeout=5)
        except subprocess.TimeoutExpired:
            return
        if r.returncode != 0:
            return
        f = [v.strip() for v in r.stdout.strip().split(",")]
        if len(f) < 6:
            return
        nv = {"pstate": f[0], "mhz": float(f[1]), "mem_mhz": float(f[2]), "util": float(f[3]),
              "watts": float(f[4]) if f[4].replace(".", "").isdigit() else None, "reasons": f[5]}
        self.c.execute("INSERT INTO samples VALUES(?,?,?,?)", (self.run, time.time() - self.t0, self.phase or "?",
                                                              json.dumps({"nv": nv})))
        if self.phase == "in_game" and nv["util"] >= 50:
            self.nv_busy = getattr(self, "nv_busy", 0) + 1
            if nv["mhz"] < 1000:
                self.nv_slow = getattr(self, "nv_slow", 0) + 1

    def go(self):
        try:
            self.tune()
            return self.watch()
        except Exception as e:
            # Never leave the game running behind an error: the next job would run beside it.
            if getattr(self, "proc", None) is not None and self.proc.poll() is None:
                try:
                    self.mark("stopping", f"bench error: {e!r}")
                    self.stop()
                except Exception:
                    pass
            if getattr(self, "run", None) is not None:
                self.c.execute("UPDATE runs SET status='error', ended=?, end_reason=? WHERE id=? AND ended IS NULL",
                               (time.time(), f"bench error: {e!r}"[:200], self.run))
            raise
        finally:
            self.untune()

    def watch(self):
        self.start()
        reason = None
        while reason is None:
            time.sleep(1)
            self.read_log()
            self.read_beacon()
            self.card_clocks()
            self.drive()
            self.write_status()
            reason = "over-1080p" if self.over else self.done_reason()
        if getattr(self, "nv_slow", 0) > getattr(self, "nv_busy", 0) / 4:
            self.c.execute("INSERT INTO notes VALUES(?,?,?)", (self.run, time.time() - self.t0,
                           f"NOT A MEASUREMENT: the NVIDIA card ran under 1000 MHz in {self.nv_slow} of "
                           f"{self.nv_busy} busy in_game samples (throttled: power cap, cables, P8)"))
            self.mark("throttled", f"card under 1000 MHz busy in_game {self.nv_slow}/{self.nv_busy}")
        stopped_by_us = reason != "exited"
        self.mark("stopping", reason)
        self.stop()
        self.read_log()
        self.replay_finish()
        code = self.proc.returncode
        status = ("ok" if reason.startswith("reached") else "stopped" if reason == "stopped by request"
                  else "crashed" if not stopped_by_us else "failed")
        if self.kind == "preload" and reason == "exited" and code == 0:
            status, reason = "ok", "preloaded"
        if self.ui4k and not self.over:
            reason = f"diag-ui4k; {reason}"
        if self.over:
            status, reason = "invalid", "over-1080p"
            self.c.execute("INSERT INTO notes VALUES(?,?,?)", (self.run, time.time() - self.t0,
                           f"INVALID: rendered or presented above 1920x1080 ({self.over})"))
        if status == "crashed" and self.x_display_event():
            # Wine ends the process on an X error from the display going away (a monitor asleep
            # or switched off: RandR asked about an output that is gone). Not the title's crash:
            # run the job again, once.
            status, reason = "interrupted", "X display event (RandR), job queued again"
            p = json.loads(self.job["params"])
            if not p.get("x_retry"):
                p["x_retry"] = 1
                self.c.execute("INSERT INTO jobs(kind,params,status,created) VALUES(?,?,?,?)",
                               (self.job["kind"], json.dumps(p), "queued", time.time()))
        off = self.track_check()
        if off:
            reason = f"{reason}; OFF SPOT: {off}"
        self.c.execute("UPDATE runs SET ended=?,status=?,end_reason=?,exit_code=? WHERE id=?",
                       (time.time(), status, reason, code, self.run))
        self.mark("ended", f"{status}: {reason}, exit {code}")
        return status, reason


def log(msg):
    line = f"{time.strftime('%F %T')} {msg}"
    print(line, flush=True)
    with open(BENCH / "daemon.log", "a") as f:
        f.write(line + "\n")


KINDS = {
    "warm": {"until": "pipelines_done", "timeout": 2400},
    # LARP_PRELOAD=1: larp makes every listed pipeline, writes the blobs and exits by itself (no input, no world).
    "preload": {"timeout": 150000, "env": {"LARP_PRELOAD": "1"}},
    # No beacon needed (another runtime such as Vesper, or any build): `hold` seconds from launch, Enter (linux
    # keycode 28) every 5 s from 40 s to 900 s to get through the front end and the prologue's prompts.
    # Results: the program's own frame log (larp's host reports; Vesper's VESPER_FRAME_CSV) and snapshots.
    "timed": {"timeout": 7200, "hold": 1500, "keys": [[40, 900, 5, 28]]},
    "smoke": {"until": "front", "timeout": 600},
    "explore": {"until": "in_area", "timeout": 3600},
    "enter": {"until": "in_game", "hold": 90, "drive": "enter_game", "timeout": 3600},
    "control": {"until": "in_control", "hold": 300, "drive": "enter_game", "timeout": 3600},
    # LARP_ROUTE=spots: once in control the player is put, frozen, on each fixed spot in turn (20 s settle,
    # then the spot's hold, measured); the run ends when the last is held. Spots from LARP_ROUTE_SPOTS.
    "route": {"until": "route_done", "drive": "enter_game", "timeout": 3600, "env": {"LARP_ROUTE": "spots"}},
    "drops": {"until": "in_game", "hold": 90, "drive": "enter_game", "timeout": 3600, "profile": "diag"},  # stays up for driving it by hand/keys; ends at timeout
    # A recorded keyboard-and-mouse route played from the control anchor (`script`, default
    # work/bench/prison-replay.txt); `tracy` captures it (a tracy profile), `shots` takes frames at those
    # seconds from the anchor. The hold is the script's length + 3 s.
    "replay": {"until": "in_control", "drive": "enter_game", "timeout": 3600, "keyboard": True,
               "env": {"LARP_RT_FALLBACK": "no-bvh"}},
}


def replay_length(script):
    """Seconds from the anchor to a replay script's last `c<seconds>` step; a `cf<frames>`
    step counts by the `# c<seconds>` its line notes (tools/bench/framelock.py writes it)."""
    last = 0.0
    for line in Path(script).read_text().splitlines():
        word = line.split("#")[0].split()[:1]
        if word and word[0].startswith("cf"):
            word = [w for w in line.split("#", 1)[-1].split() if w.startswith("c") and not w.startswith("cf")][:1]
        if word and word[0].startswith("c"):
            try:
                last = max(last, float(word[0][1:]))
            except ValueError:
                pass
    return last


def cmd_enqueue(a):
    c = db()
    p = dict(KINDS[a.kind])
    env = dict(p.get("env", {}))
    env.update(dict(e.split("=", 1) for e in a.env))
    p.update({"gpu": a.gpu, "profile": a.profile or p.get("profile", "release"), "env": env, "args": a.args})
    if a.timeout:
        p["timeout"] = a.timeout
    if a.front_wait:
        p["front_wait"] = a.front_wait
    if a.hold is not None:
        p["hold"] = a.hold
    if a.turn:
        p["turn"] = True
    if a.tracy:
        p["tracy"] = True
    if a.card_times or a.tracy:  # per-pipeline GPU timestamps: the GPU zones Tracy shows (all of them)
        env.setdefault("LARP_CARD_TIMES", "1")
        env.setdefault("LARP_CARD_TIMES_TOP", "5000")
    if a.shots:
        p["shots"] = [int(x) for x in a.shots.split(",")]
    if a.script:
        p["script"] = a.script
    if a.dumps:
        p["dumps"] = True
    if a.rgp_at is not None:
        p["rgp_at"] = a.rgp_at
    for _ in range(a.count):
        jid = c.execute("INSERT INTO jobs(kind,params,status,created) VALUES(?,?,?,?)",
                        (a.kind, json.dumps(p), "queued", time.time())).lastrowid
        print(f"job {jid}: {a.kind} {p}")


def cmd_daemon(a):
    c = db()
    # A job left running by a daemon that died: mark it, never pretend it finished.
    for j in c.execute("SELECT id, run_id FROM jobs WHERE status='running'").fetchall():
        c.execute("UPDATE jobs SET status='interrupted', ended=? WHERE id=?", (time.time(), j["id"]))
        c.execute("UPDATE runs SET status='interrupted', ended=?, end_reason='daemon restarted' WHERE id=? AND ended IS NULL",
                  (time.time(), j["run_id"]))
    log(f"daemon {os.getpid()} up")
    while True:
        pause = BENCH / "pause"
        if pause.exists():
            STATUS.write_text(json.dumps({"t": time.time(), "daemon_pid": os.getpid(), "idle": True,
                                          "paused": pause.read_text().strip()}))
            time.sleep(5)
            continue
        free_gb = shutil.disk_usage(WORK).free / 2**30
        if free_gb < MIN_FREE_GB:
            # A run writes ~0.1-1 GB of log plus caches; a full disk ends the daemon mid-run
            # (sqlite disk I/O error) and the run with it.
            STATUS.write_text(json.dumps({"t": time.time(), "daemon_pid": os.getpid(), "idle": True,
                                          "waiting": f"disk: {free_gb:.1f} GB free, under {MIN_FREE_GB}"}))
            time.sleep(30)
            continue
        j = c.execute("SELECT * FROM jobs WHERE status='queued' ORDER BY id LIMIT 1").fetchone()
        if j and not session_up():
            STATUS.write_text(json.dumps({"t": time.time(), "daemon_pid": os.getpid(), "idle": True,
                                          "waiting": "no graphical session (login) yet"}))
            time.sleep(5)
            continue
        if j and (WORK / "saves" / "in-game").exists() and (WORK / "saves" / "in-game").read_text().strip() == "mine":
            # The user's own playthrough is in the game (play.sh --save-swap): a run would start from it.
            STATUS.write_text(json.dumps({"t": time.time(), "daemon_pid": os.getpid(), "idle": True,
                                          "waiting": "your saves are in the game: ./play.sh --save-swap to swap the prison save back"}))
            time.sleep(10)
            continue
        if not j:
            STATUS.write_text(json.dumps({"t": time.time(), "daemon_pid": os.getpid(), "idle": True}))
            time.sleep(3)
            continue
        c.execute("UPDATE jobs SET status='running', started=? WHERE id=?", (time.time(), j["id"]))
        try:
            status, reason = Watch(c, j).go()
            c.execute("UPDATE jobs SET status=?, ended=?, note=? WHERE id=?", ("done" if status == "ok" else status, time.time(), reason, j["id"]))
        except Exception as e:  # recorded, the daemon goes on
            log(f"job {j['id']}: {e!r}")
            c.execute("UPDATE jobs SET status='error', ended=?, note=? WHERE id=?", (time.time(), repr(e), j["id"]))


def fmt_t(t):
    return time.strftime("%m-%d %H:%M:%S", time.localtime(t)) if t else "-"


def cmd_status(a):
    c = db()
    st = json.loads(STATUS.read_text()) if STATUS.exists() else {}
    alive = st.get("daemon_pid") and Path(f"/proc/{st['daemon_pid']}").exists() and time.time() - st.get("t", 0) < 30
    print(f"daemon: {'up pid ' + str(st['daemon_pid']) if alive else 'DOWN'}")
    if st.get("run"):
        b = st.get("beacon") or {}
        pl = b.get("pipelines", {})
        print(f"run {st['run']} ({st['kind']}, setup {st['setup']} run #{st['seq_in_setup']}): {st['elapsed_s']} s, "
              f"phase {st['phase']} (furthest {st['max_phase']})")
        if b:
            print(f"  ticks {b['ticks']} ({b['tick_hz']}/s)  frames {b['frames']} ({b['frame_hz']}/s)  sessions {b['sessions']}  "
                  f"pipelines made {pl.get('made')} loaded {pl.get('loaded')} making {pl.get('making')} queued {pl.get('queued')}")
        print(f"  log {st['log']}")
    q = c.execute("SELECT id,kind,created FROM jobs WHERE status='queued' ORDER BY id").fetchall()
    print(f"queue: {len(q)}" + "".join(f"\n  job {r['id']} {r['kind']} since {fmt_t(r['created'])}" for r in q))


def current_run():
    st = json.loads(STATUS.read_text()) if STATUS.exists() else {}
    if not st.get("run"):
        sys.exit("no run in progress")
    return st


def cmd_input(a):
    """Appends steps to the current run's input control file (LARP_INPUT_CONTROL), one per argument."""
    st = current_run()
    with open(st["control"], "a") as f:
        for step in a.steps:
            f.write(step + "\n")
    c = db()
    for step in a.steps:
        c.execute("INSERT INTO phases VALUES(?,?,?,?)", (st["run"], st["elapsed_s"], "input", step))
    print(f"run {st['run']}: {a.steps}")


def cmd_stop(a):
    st = current_run()
    (BENCH / f"stop-{st['run']}").touch()
    print(f"run {st['run']}: stop requested")


def cmd_runs(a):
    c = db()
    for r in c.execute("""SELECT r.*, s.profile, s.gpu, s.build FROM runs r JOIN setups s ON s.id=r.setup_id
                          ORDER BY r.id DESC LIMIT ?""", (a.n,)):
        dur = (r["ended"] or time.time()) - r["started"]
        ne = c.execute("SELECT COUNT(*), COALESCE(SUM(count),0) FROM errors WHERE run_id=?", (r["id"],)).fetchone()
        print(f"run {r['id']:4} {fmt_t(r['started'])} {r['kind']:6} setup {r['setup_id']} #{r['seq']} {r['gpu']}/{r['profile']}@{r['build']} "
              f"{dur:7.0f}s {r['status']:11} furthest={r['max_phase']:15} {r['end_reason'] or ''}  [{ne[0]} distinct warnings/errors, {ne[1]} total]")


def cmd_show(a):
    c = db()
    r = c.execute("SELECT * FROM runs WHERE id=?", (a.run,)).fetchone()
    s = c.execute("SELECT * FROM setups WHERE id=?", (r["setup_id"],)).fetchone()
    print(dict(r)); print("setup", dict(s))
    print("phases:")
    for p in c.execute("SELECT * FROM phases WHERE run_id=? ORDER BY t", (a.run,)):
        print(f"  {p['t']:8.1f}s {p['phase']:15} {p['detail']}")
    print("errors (distinct, by count):")
    for e in c.execute("SELECT * FROM errors WHERE run_id=? ORDER BY count DESC LIMIT 30", (a.run,)):
        print(f"  {e['count']:6}x {e['level']:5} first {e['first_t']:.0f}s  {e['text'][:200]}")
    for n in c.execute("SELECT * FROM notes WHERE run_id=?", (a.run,)):
        print(f"note: {n['text']}")
    for x in c.execute("SELECT * FROM artifacts WHERE run_id=?", (a.run,)):
        print(f"artifact {x['kind']}: {x['path']}")
    spots = {}
    for row in c.execute("SELECT t, data FROM samples WHERE run_id=? ORDER BY t", (a.run,)):
        try:
            b = json.loads(row["data"])
        except (TypeError, ValueError):
            continue
        r = b.get("route") or {}
        if r.get("stage") == "hold" and b.get("phase") == "in_game":
            sp = spots.setdefault((r.get("laps", 0), r["spot"]), {"fps": [], "queued": 0})
            sp["fps"].append(b.get("frame_hz", 0.0))
            sp["queued"] = max(sp["queued"], b["pipelines"]["making"] + b["pipelines"]["queued"])
    if spots:
        print("spots (hold windows; beacon frame rate over each sample):")
        for (lap, name), sp in spots.items():
            f = sorted(sp["fps"])
            mean = sum(f) / len(f)
            print(f"  lap {lap} {name:18} {len(f):4} samples  mean {mean:6.2f} fps  low 5% {f[len(f) // 20]:6.2f}"
                  f"  pipelines queued max {sp['queued']}" + ("  NOT VALID: compiling" if sp["queued"] else ""))


def cmd_setups(a):
    c = db()
    for s in c.execute("SELECT * FROM setups ORDER BY id"):
        counts = c.execute("SELECT status, COUNT(*) n FROM runs WHERE setup_id=? GROUP BY status", (s["id"],)).fetchall()
        far = c.execute("SELECT max_phase, COUNT(*) n FROM runs WHERE setup_id=? GROUP BY max_phase", (s["id"],)).fetchall()
        print(f"setup {s['id']} {s['runner']} {s['build']} exe {s['exe_sha256'][:12]} {s['gpu']}/{s['profile']} {s['switches']}\n"
              f"   runs: {', '.join(f'{x[0]} {x[1]}' for x in counts) or 'none'};  furthest: {', '.join(f'{x[0]} {x[1]}' for x in far)}")


def main():
    ap = argparse.ArgumentParser()
    sp = ap.add_subparsers(dest="cmd", required=True)
    e = sp.add_parser("enqueue"); e.add_argument("kind", choices=KINDS); e.add_argument("--gpu", default="amd")
    e.add_argument("--profile"); e.add_argument("--timeout", type=int)
    e.add_argument("--front-wait", type=int, help="press A after this many seconds in the front end even while pipelines are made"); e.add_argument("--count", type=int, default=1)
    e.add_argument("--hold", type=int, help="seconds to stay at the goal phase (default per kind)")
    e.add_argument("--turn", action="store_true", help="once controllable, walk right (pad D) and stop, every 3 s")
    e.add_argument("--tracy", action="store_true", help="replay: capture it with Tracy (use a tracy profile build)")
    e.add_argument("--shots", help="replay: frames at these seconds from the anchor, e.g. 5,15,25")
    e.add_argument("--card-times", action="store_true", help="LARP_CARD_TIMES=1 (on by itself with --tracy)")
    e.add_argument("--rgp-at", type=float, help="replay: one RGP thread trace (RADV) of the frame at this second")
    e.add_argument("--dumps", action="store_true", help="replay: each shot is a full dump (ops, targets; a diag build)")
    e.add_argument("--script", help="replay: the script (default work/bench/prison-replay.txt)")
    e.add_argument("--env", action="append", default=[], help="NAME=VALUE for the run"); e.add_argument("args", nargs="*")
    sp.add_parser("daemon"); sp.add_parser("status")
    r = sp.add_parser("runs"); r.add_argument("-n", type=int, default=20)
    s = sp.add_parser("show"); s.add_argument("run", type=int)
    sp.add_parser("setups")
    i = sp.add_parser("input"); i.add_argument("steps", nargs="+", help="e.g. 'press A' 'stick l 0 1'")
    sp.add_parser("stop")
    a = ap.parse_args()
    {"enqueue": cmd_enqueue, "daemon": cmd_daemon, "status": cmd_status, "runs": cmd_runs, "show": cmd_show, "setups": cmd_setups, "input": cmd_input, "stop": cmd_stop}[a.cmd](a)


if __name__ == "__main__":
    main()
