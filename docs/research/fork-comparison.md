# Fork comparison (queued 2026-12-09): ours against pascal-gtx10 and vesper-rdna1

Both forks were reported to give high fps on our two cards. This compares them with our builds on makwa, the same
machine, the same Wine and vkd3d-proton, the same game build, every run (from job 306) starting from the same
save: the autosave a new game makes as the prison sequence begins (SARC0015; one dialogue to skip).

Read the results: `python3 tools/bench/analysis/fork_compare.py` (every run from job 297 on), or with run ids.

## The builds

| bench profile | what | built |
|---|---|---|
| `release.premerge1209` | ours, perf/pad-record 49d6ebd | makwa |
| `release.merge1209` | ours + upstream/main 948acdd (85 commits), 06f0c965 on perf/upstream-merge-1209 | makwa |
| `release.pascal1209` | cicicitroen/pascal-gtx10 c9ebe03 (larp 1.2.6-rc.1 = upstream 6e1c82a2 + the "Pack GTX10" commit) with our bench plumbing added; `d3d12.dll` is its meshemu proxy | kermode |
| `release.vesper1209` | Fabrizio-Franco1405/vesper-rdna1 17a6b66 (Vesper v0.9.2 + RDNA1 mesh emulation) | kermode |

**pascal-gtx10.** A pack for upstream larp: its own larp changes (an indirect-light stand-in, `ambient.rs`; mesh
emulation hooks; ray misses) and meshemu, a `d3d12.dll` proxy that emulates mesh shaders, loaded beside larp.exe
and passing everything else to the real d3d12.dll (here vkd3d-proton, which `prefix.sh` puts in System32).
Built as the pack builds it (`outils/compiler-larp.ps1`: release, fat LTO, one codegen unit, x86-64-v2;
`compiler-meshemu.ps1`: /O2 AVX2), cross-built: larp with cargo-xwin, the proxy with clang-cl + lld-link on the
xwin SDK from its GNU-syntax `.S` files (llvm-ml rejects one MASM construct). meshemu-conv (its shader
converter) with cargo-xwin, beside the official x64 dxcompiler.dll and dxil.dll.

Bench plumbing added to it, nothing that renders (branch `bench-plumbing` of `~/larp-build/forks/pascal-gtx10`
on kermode, never pushed): our `beacon.rs` and `route.rs`; our input module (control channel, scripts) with its
`clock.rs` (inert unless LARP_FIXED_CLOCK) and `mouse.rs`; the beacon's four hook calls and the focus entry of the
hook table; two stubs (a clock-trace thread id, a replay shot's file name), both unused by the route.

**vesper-rdna1.** Not larp: Vesper, another runtime, and its fork adding mesh emulation for RDNA1. Its parent
(monte-alt/vesper v0.9.3, ~20 fps at 1440p) targets RDNA 2-4 only and needs hardware mesh shaders, so on the
5700 XT only the fork can run. The fork's own README gives 2-5 fps on a 5700 XT (v38, interior prologue).
Built as its README says (release, `--locked`), with `target-cpu=haswell` for makwa's CPU instead of `native`.

## Settings: most of the pack's speed may be its settings

The pack's `settings-gtx10.ini` sets nearly every quality option to `low` and `upscaler_mode = 0.4` with FSR
(`LARP_UPSCALER=fsr`): 40 % render scale. Its launcher also leaves out 34 shaders (`LARP_LEAVE_OUT`), skips three
pipelines and sets its light stand-in. Our runs use default quality, no upscaler. So the NVIDIA runs cross them:
each build with its own settings, and each with the other's. A second data folder, `work/data-gtx10`, holds the
pack's settings.ini (as its launcher writes on a first run); run.sh takes `LARP_DATA_DIR` from the job.
Pack environment used: `work/bench/enqueue-matrix-1209.py` (`PACK`), less its keyboard/mouse controls (the bench
drives a pad) and its on-screen perf overlay.

## The runs (jobs 302-317, `work/bench/enqueue-matrix-1209.py`)

| jobs | card | what |
|---|---|---|
| 298-299, 302-304 | 5700 XT | ours, merged against pre-merge, spots route (A B A B; 299 = run 282 started from 281's autosave: valid, it held the spots) |
| 305-306 | 1080 Ti | preloads (every pipeline made) for ours and the pack |
| 307-312 | 1080 Ti | spots route: ours / pack as shipped, alternated twice; pack with our settings; ours with the pack's |
| 313-317 | 5700 XT | `timed` (below): Vesper warm-up (40 min), then Vesper and ours alternated twice (25 min each) |

**`timed` runs** (a bench kind added for Vesper, which has no beacon and no route): the run lasts `hold` s from
launch; Enter is pressed every 5 s from 40 s to 900 s (ydotool, to the focused game window) to get through the
front end and the prologue's prompts; measured over the last 480 s. Not spot-gated: the frames the Vulkan
screenshot layer takes (folder in the log's `# snapshots=` line) show where each run was. Ours runs on the same
harness so the two are compared like for like. Vesper's results come from its `VESPER_FRAME_CSV` (every frame).

## Bench changes made for this

- Saves: every run starts from the prison-start autosave (SARC0015, kept in both data folders); any other story
  save is moved out of the run's data folder into `work/save-backup-bench/run-<N>/` before launch
  (`Watch.clear_saves`; the user's own saves are in `work/save-backup-20261209/`). Runs 283-286 ran with no save at
  all (an extra cinematic to skip): consistent among themselves, so the 5700 XT merge result stands. Vesper keeps
  saves in its own folder: its warm-up run makes its own prison-start autosave, which its measured runs load.
- Timed runs press keys only while the game's window has focus (never a terminal); jobs 306-317 were held until
  the queue was idle and released after a daemon restart (`work/bench/release-held-1209.sh`).
- run.sh: `LARP_DATA_DIR` from the caller; `vesper.exe` in a build folder without larp.exe, with its own cache,
  data and frame CSV under `work/vesper/` and `work/logs/`.
- bench.py: the `timed` kind; pkill covers vesper.exe; before a launch of a build with meshemu-conv,
  `tools/bench/meshemu-corner.sh` (the pack launcher's pre-launch "corner" conversion, ported from PowerShell).

## Shader caches

No measured run should compile anything. The translation cache (`work/cache/shaders`, shared by every larp
build) is keyed by the translator's own source, the host's forms (NVIDIA, wave size, ...) and the translator
switches set: an entry is reused wherever the output would be the same, and only there. So each build translates
once per card, in its preload (merged on the 5700 XT: run 280, 19071 translations; the merge changed the
translator, so the pre-merge entries could not serve it), and every route run since has hit 19071 of 19071 with
no pipeline made without its blob. Each build's preload sets the same translator switches as its route runs
(pascal: `LARP_RT_MISS=1` in both). Vesper's warm-up fills its own cache. `fork_compare.py` prints each run's
counters and flags any run that compiled while measured.

## Caveats

- The forks are built for Windows (native D3D12 and the Agility SDK); here they run on vkd3d-proton.
- Vesper's timed windows are where the game was after ~16 min of Enter presses, not a fixed place; check its
  frames before comparing numbers.
- meshemu converts shaders in the background on its first runs; the corner pass runs before each launch.
  Pascal's second pair of runs is nearer its steady state than the first.

## Results

### 5700 XT: ours, merged against pre-merge (spots route, fps median of host reports)

| spot | pre-merge 281 | pre-merge 284 | merged 282 | merged 283 | merged 285 |
|---|---|---|---|---|---|
| street | 12.6 | 11.6 | 12.0 | 12.5 | 12.3 |
| towers | 17.9 | 17.6 | 17.3 | 18.1 | 17.3 |
| overpass | 11.4 | 11.8 | 11.7 | 11.6 | 11.7 |
| underpass | 14.9 | 15.2 | 15.1 | 15.2 | 14.8 |

All holds at the spots' coordinates (track) and on the spots (hold frames, run 285 checked by eye).
No difference beyond run-to-run spread (up to 1 fps at street between two runs of one build): upstream's 85
commits neither help nor hurt here. Every run held all four spots (track). Run 282 started from the prison-start
autosave (the others with none): it holds the same spots, so it counts.

### 1080 Ti: both builds crash (runs 286-292, 2026-12-09 afternoon)

- **Ours, merged:** the preload (run 286) is fine: 19,074 translations and 72,592 pipelines, all cached. Both
  route runs crashed. Run 288 held street, then at the teleport to towers the kernel logged 55
  `NVRM: Xid 13 ... TEX FORMAT` lines; 30 s later the title wrote to 0x0 (exit 5). Run 291 did the same as street
  settled (65 Xid lines). The pre-merge build does the same (run 296: held street, 107 Xid 13 lines at the teleport to towers, exit 5): it is older than the merge.
- **Pascal:** every launch exits with 3 (preload after 195 s, then each launch within ~10 s). A launch with
  `WINEDEBUG=+seh` (run 292) shows why: NVIDIA's driver (580.196.07) faults on a null read inside
  `vkCreateComputePipelines` while pascal makes a compute pipeline (`err:vulkan:vkCreateComputePipelines
  Exception 0xc0000005 in Unix call`). The pack is made for NVIDIA's Windows driver; on makwa it cannot be
  measured. Jobs 310-312 are held. meshemu's converter reads an Unreal Engine 4.26 pak (`pakchunk0-WindowsNoEditor`),
  which this title doesn't have: it converts nothing here, whatever the platform.

### Pascal as published (c9ebe03, no plumbing), its own caches (runs 294-295)

The shared cache was not the cause: on caches of its own pascal still exits with 3 (run 295, 51 s, 12 compile
threads). Run 294 (6 threads while held, the launcher's setting) ran 22 min without a crash, at ~50 pipelines a
minute with 58,391 to go; stopped by hand. Suspect: many compiles at once on NVIDIA's Linux driver (the pack's
launcher says to use 2 threads if the first start crashes). Job 322: its precompile exactly as its launcher runs it.

### Pascal on the 1080 Ti: what the crash is not (runs 297-306)

Every launch of pascal (published c9ebe03 or ours with plumbing) on makwa's 1080 Ti dies with exit 3. Wine's
exception trace (run 292): NVIDIA's driver (580.196.07) reads 0x2c8 inside `vkCreateComputePipelines`. Ruled out,
one run each:

| suspect | test | result |
|---|---|---|
| our shared caches | fresh caches of its own (`LARP_CACHE_DIR`, `__GL_SHADER_DISK_CACHE_PATH`) | crashes (295) |
| compile threads | the launcher's own 2 (6 held) | crashes (297, 26 s) |
| its reloaded pipeline blobs | blobs set aside | crashes (298) |
| one bad shader | vkd3d dumps (300, 301) end on the same compute shader, title 95988cc1e16f1d89 (diag build, 303); left out | crashes on another (305) |
| file descriptors | sampled each second (306) | 770 open, limit 1,048,576 |

What fits: the fault comes after about 2,200 compute shaders compiled (2174, 2169, 2266 in runs 300, 301, 305),
whichever they are; a first launch on empty caches compiles slowly (translations) and so lasted 22 minutes
(294). Our own build made 72,592 pipelines on the same card and driver without this (286); pascal differs in its
translator's output and the meshemu proxy in front of vkd3d-proton (pascal refuses to run without it on this card).
Diagnostic build (one log line): branch `diag-shader-hash` in `~/larp-build/forks/pascal-diag` on kermode.
