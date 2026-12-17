"""Smoke-test the Windows PowerShell launcher with pwsh and a POSIX stand-in.

Run on macOS/Linux with PWSH set to pwsh if it is not on PATH. No game,
installed runtime, real data folders or Windows settings are accessed.
"""
import csv
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1] / "release/windows-rdna1"
PWSH = os.environ.get("PWSH", "pwsh")
ENV = dict(os.environ, LARP_FOG_VOLUMES="1", LARP_FRAME_GENERATION="4x",
           LARP_MESH_FAST="1", LARP_FSR_AUTO_EXPOSURE="1", LARP_EXPOSURE="1",
           LARP_ROUTE="drive", LARP_FRAME_GENERATOR="dlss", LARP_RDNA1_LIGHTING="interior", LARP_RDNA1_PERF="reference")

STAND_IN = """#!/bin/sh
env | sort | sed -n '/^LARP_/p'
printf '%s\\n' "$@"
printf 'INFO RDNA1_RESULT v1,incomplete\\n' >&2
if [ "$LARP_RDNA1_LIGHTING" = relight ]; then
    printf 'RDNA 1 Relight commands gather=14 captured=10 no_colour=4 combine=14 recorded=14\\n' >&2
    printf 'RDNA 1 Relight commands gather=15 captured=11 no_colour=4 combine=15 recorded=15\\n' >&2
    printf 'RDNA 1 lighting GPU samples \\033[2mlight_points\\033[0m\\033[2m=\\033[0m144 paired=144 lit=103 scatter_points=144 reduced=21 personal=/private/sentinel\\n' >&2
    printf 'RDNA 1 in-place scattering commands checked=16 matched=15 filtered=15 no_scene=1 different_target=0 aborted=0\\n' >&2
fi
if [ "$MEASURE" = 1 ]; then
    printf 'INFO RDNA1_RESULT v1,2983,60.000,49.72,31.91,20.00,20.00,250.00,2,1,0,off,1920x1080,FSR,0.5882,SDR,0.00,0,2200,3100,840,32.00,7\\n' >&2
    printf 'INFO RDNA1_RESULT v1,2400,60.000,40.00,20.00,35.00,50.00,120.00,1,1,6219,FSR-2x,2560x1440,FSR,0.6667,SDR,-0.50,1,1200,0,0,0.00,0\\n' >&2
fi
exit "$RESULT"
"""


def test(temp):
    base = Path(temp) / "Runtime [test] with spaces"
    shutil.copytree(ROOT, base)
    game = Path(temp) / "Game folder"
    game.mkdir()
    title = game / "game_scarlett_master.exe"
    title.touch()
    exe = base / "bin/larp.exe"
    exe.write_text(STAND_IN)
    exe.chmod(0o755)
    logs = base / "logs"
    table = logs / "frame-times.csv"
    light = logs / "lighting.csv"
    ini = base / "options.ini"
    settings = base / "rdna1.ini"
    log = logs / "play.log"
    defaults = settings.read_text()
    assert [p.relative_to(base).as_posix() for p in base.rglob("*.cmd")] == ["series-s.cmd"]
    # The build title can name World Controls even when the menu is disabled.
    if not (base / "BUILD.txt").exists():
        (base / "BUILD.txt").write_text("RDNA 1 with World Controls")
    cmd = (base / "series-s.cmd").read_text()
    assert r'"%~dp0bin\launch.ps1" %*' in cmd and "exit /b %result%" in cmd

    def run(*args, code=0, expect=0, measure=False, reply=""):
        command = [PWSH, "-NoProfile", "-File", str(base / "bin/launch.ps1"), *args]
        result = subprocess.run(command, input=reply, timeout=30, capture_output=True, text=True,
                                env=dict(ENV, RESULT=str(code), MEASURE=str(int(measure))))
        assert result.returncode == expect, (command, result.stdout, result.stderr)
        return result.stdout + result.stderr

    def rows(path):
        with path.open(encoding="utf-8-sig", newline="") as src:
            return list(csv.DictReader(src))

    def verify(scale="balanced", cap=60, budget="default", intro=False, world=True, fg="2x"):
        text = log.read_text(encoding="utf-8-sig")
        expected = {
            "ALLOW_NO_RT": "1", "RT_FALLBACK": "no-bvh", "LOG": "info", "KEPT_MIPS_MB": "64",
            "KEEP_WORLD_LOAD": "1", "UPSCALER": "fsr", "UPSCALER_SCALE": scale,
            "SHARPENING": "0.3", "FOG_VOLUMES": "thin-haze", "CLEAR_DROPPED_RT": "0",
            "RDNA1_LIGHTING": "relight", "RDNA1_PERF": "balanced",
            "AMBIENT_FILL": "0.02", "SHADOW_LIFT": "0.08", "FRAME_RATE": str(cap),
            "CACHE_DIR": str(base / "cache"), "DATA_DIR": str(base / "data"),
            "DLSS_PATH": str(base / "bin/dlss"), "FSR_PATH": str(base / "bin/fsr"),
            "DS_TRIGGERS": "1", "PROMPTS": "auto", "TRAINER": "1"
        }
        if world:
            expected["ROUTE"] = "world"
        if fg == "2x":
            expected["FRAME_GENERATOR"] = "fsr"
        if fg != "game":
            expected["FRAME_GENERATION"] = fg
        profile = "world" if world else "relight"
        env = dict(line[5:].split("=", 1) for line in text.splitlines() if line.startswith("LARP_"))
        assert env == expected, (env, expected)
        args = ["run", str(title), "--execute", "--console", "series-s"]
        if budget != "default":
            args += ["--stream-budget", str(budget)]
        args += ["--"]
        if not intro:
            args += ["-skipToIIS"]
        assert text[text.index("run\n"):].splitlines()[:len(args)] == args, text
        assert f"RDNA1 profile={profile} lighting=relight fog=thin-haze performance=balanced mesh=standard scale={scale}" in text
        return text

    output = run(reply=f'"{game}"\n', measure=True)
    assert "Enter the folder containing" in output and "Profile world" in output and "World Controls   F4" in output
    first = verify()
    assert (base / "data").is_dir() and (base / "cache").is_dir()
    assert list(base.glob("data*")) == [base / "data"]
    assert "--stream-budget" not in first
    samples = rows(table)
    assert len(samples) == 2 and samples[0]["Profile"] == "world"
    assert samples[0]["FPS"] == "49.72" and samples[0]["Low1"] == "31.91"
    assert samples[0]["HazeHits"] == "840" and samples[0]["GPUDetileMiB"] == "32.00"
    assert samples[1]["Gen"] == "FSR-2x" and samples[1]["ExposureEV"] == "-0.50"
    assert len(rows(light)) == 1
    counts = rows(light)[0]
    for key, value in dict(Gather="15", Captured="11", LightPoints="144", Paired="144",
                           Lit="103", Matched="15", Reduced="21", Filtered="15").items():
        assert counts[key] == value, counts
    print("Series S, Relight, local data, arguments and reports passed", flush=True)

    # Stale settings must not override Relight or select a different data folder.
    marker = base / "data/user-marker"
    marker.write_bytes(b"unchanged")
    leftover = logs / "play.log.err"
    leftover.write_text("interrupted session")
    (base / "lighting.ini").write_text("lighting_profile=daylight\nindoor_test=clear-room\n")
    ini.write_text("frame_rate=40\nstream_budget=2450\nold_option=ignored\n")
    settings.write_text("upscaler_scale=quality\n")
    output = run("-Intro", code=17, expect=17, measure=True)
    assert "Enter the folder containing" not in output
    assert "-skipToIIS" not in verify("quality", 40, 2450, intro=True)
    assert (logs / "play.previous.log").read_text() == first
    assert (logs / "play.previous.log.err").read_text() == "interrupted session"
    assert not leftover.exists()
    assert rows(table)[-1]["ExitCode"] == "17" and rows(light)[-1]["Exit"] == "17"
    assert rows(table)[-1]["Cap"] == "40" and rows(table)[-1]["StreamMB"] == "2450"
    intervals = logs / "relight-trace.csv"
    perf = logs / "performance.csv"
    assert rows(intervals)[-1]["Lit"] == "103"
    assert rows(perf)[-1]["GenerationSetting"] == "2x"
    assert rows(perf)[-1]["Scale"] == "quality"
    for path in (light, table, intervals, perf):
        for sensitive in (str(base), str(game), "/private/sentinel"):
            assert sensitive not in path.read_text()
    for field, path in (("frame_rate", ini), ("stream_budget", ini), ("upscaler_scale", settings),
                        ("world_controls", settings), ("frame_generation", settings)):
        ini.write_text("")
        settings.write_text(defaults)
        path.write_text(f"{field}=bad\n")
        assert field + " must be" in run(expect=1)
    settings.rename(base / "unused.ini")
    ini.rename(base / "old-options.ini")
    assert "Could not find" in run("-GameDir", str(base), expect=1)
    run("-GameDir", str(game))
    verify()
    assert marker.read_bytes() == b"unchanged"
    assert len(rows(light)) == 3 and len(rows(table)) == 4
    fallback = run("-NoWorld", "-NoFG")
    assert "World Controls   F4" not in fallback and "Profile relight" in fallback
    verify(world=False, fg="off")
    assert rows(light)[-1]["Profile"] == "relight"
    settings.write_text("world_controls=off\nframe_generation=game\n")
    run()
    verify(world=False, fg="game")
    settings.write_text("world_controls=on\nframe_generation=off\n")
    run()
    verify(fg="off")
    assert list(base.glob("data*")) == [base / "data"]
    assert marker.read_bytes() == b"unchanged"
    assert len(rows(perf)) == 6
    exe.rename(exe.with_suffix(".old"))
    assert "Missing bin/larp.exe" in run(expect=1)
    print("Option handling, default fallback, log rotation, CSV privacy and exit codes passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rdna1-launch-") as temp:
        test(temp)
