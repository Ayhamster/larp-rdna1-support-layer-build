# Performance plan (2026-12-08)

Order agreed with the user: lighting first (so we optimise the frame we keep), then before/after A/Bs of each
item below. Every number must come from a state-gated measurement (in world, compile queue empty, fixed spot);
see memory `profiling-know-game-state`.

## Start here (state at the end of 2026-12-09)

Read this section, then the "Copy queue" section at the end. Everything between is history, oldest first.

**Setup.** kermode drives makwa over ssh. Repo: makwa `~/git/larp/src`. Base for all new work: branch `perf/v131-merge` (ours + upstream
v1.3.1-linux-rc.3, 59c797fa); branch from it. Bench:
`tools/bench/bench.py enqueue route ...`, results in `~/git/larp/work/bench/bench.db`. Standard route: the
`spots` route, "option A" (`work/bench/spots-busy30.txt`, `LARP_ROUTE_SETTLE=4`, holds of 30 s on the game's clock),
`LARP_RT_FALLBACK=1 LARP_MESH_HOIST=1`. Builds are kept per change as `work/bin-<profile>.<name>`
(`bin-tracy.clock`, `bin-diag.copybatches`, ...). Never build or run CPU-heavy work on makwa while a bench job
is queued or running (run 263 was spoiled by one). The analysis scripts are in `tools/bench/analysis/` (README
there); a route run's per-spot numbers come from `holdslice.sh <run>` and then those scripts.

**The frame now (RX 5700 XT, run 271, `bin-tracy.clock`, Tracy):**

| spot | frame ms (median) | GPU busy | busy share |
|---|---|---|---|
| street | 92.0 | 79.9 | 84% |
| towers | 65.1 | 54.7 | 81% |
| overpass | 97.3 | 82.2 | 82% |
| underpass | 76.8 | 68.0 | 77% |

By kind (run 271, card times, clean windows, ms a frame): mesh emulation 16-37, draws 20-34, compute 13-14,
graphics idle 8-16.

**What is established (with the run that shows it):**

1. The graphics queue stalls 5.9-8.5 ms a frame while copies it waits for run on the copy queue (runs 276-277,
   GPU timestamps on both queues, one counter). A further 0.9-1.8 ms passes between the copies ending and graphics
   starting (cross-queue wake-up).
2. The copy queue's card time is PCIe bandwidth: 157 us per MB, R2 0.84 over 12,968 batches (run 278). Forcing
   the link to 2.5 GT/s raised it to 681 us/MB, R2 0.98 (run 279): 4.3x against 3.9x less bandwidth. Copy count,
   barriers and jumps explain about 15%.
3. Why the bus is slow: the i7-5820K offers PCIe 3.0 only, and the 5700 XT is on its x8 root port (`00:02.0`);
   the 1080 Ti is on the x16 port (`00:03.0`). About 6.4 GB/s.
4. The bytes a frame: fed graphics heap 28-35 MB (cache write-backs about 21 MB in 6-13k small ranges, transient
   releases about 12 MB), buffer objects 16-17 MB (about 280 KB each), taken buffers about 8 MB.
5. Ruled out, with data: joining copies across gaps (gap bytes are not final: unsafe); fewer copies or dispatches
   (at most about 1 ms, per the fit); writing the heap feed straight into card memory over the BAR (the same bytes
   cross the same bus, and it costs the title's threads 3.2-4.3 ms more CPU, run 275); "the copy queue runs on
   SDMA" (it does not: RADV exposes no transfer queue, so vkd3d-proton puts the copy queue on async compute, and
   RADV makes each copy a compute dispatch).

**Upstream merge and fork comparison (2026-12-09, later):** upstream/main 948acdd merged as 06f0c965 (branch
`perf/upstream-merge-1209`); ours against pascal-gtx10 (1080 Ti) and vesper-rdna1 (5700 XT) queued as jobs
302-317: `docs/research/fork-comparison.md`, results with `tools/bench/analysis/fork_compare.py`. Every bench run
now starts from the prison-start autosave, other story saves moved out (bench.py `clear_saves`).

**Commit ids:** this branch was rewritten on 2026-12-09 to drop AI co-author lines before its first push; ids
quoted below that date are the old ones: `work/v131-strip-commit-map.txt` maps old to new (old branch kept locally
as `backup/v131-merge-before-strip`).

**v1.3.1 merge (2026-12-09, evening):** upstream `v1.3.1-linux-rc.3` merged as 59c797fa on `perf/v131-merge`,
now the base. Against `release.merge1209`, A B A B (runs 308-311, all four spots held, no translations, every
pipeline from its blob): street 12.3/13.1 vs 12.3/12.1, towers 17.9/17.4 vs 17.7/16.2, overpass 11.5/11.5 vs
11.6/11.3, underpass 14.9/14.8 vs 15.4/14.8 fps: a tie. Its main fix (#4650, the fps collapse on cards under
10 GB) grows with driving, which 30 s holds never reach: untested here. Build to play:
`tools/linux/build-play.sh`, then `./play.sh --build play` (fat LTO, haswell, no debug info, logging compiled out;
F10 and Shift+F9 kept).

**Open, in order (the user decides):**

- B. Swap the two cards' slots so the 5700 XT gets the x16 port (user, by hand), then a route run with
  `bin-diag.copybatches` + `LARP_COPY_STAMPS=1 LARP_COPY_BATCHES=...`. Expected (not measured): about half the
  copy time.
- C. Measure how many of the 53-61 MB a frame are unchanged since last sent, per kind, and what checking costs
  (diagnostics only). Only then decide whether skipping unchanged bytes is worth building.
- The remaining graphics idle: in Tracy (run 271) the submitter waits at its in-flight limit (`wait: the line of
  flights`) during most GPU idle; the 0.9-1.8 ms cross-queue wake-up.
- Mesh emulation, the largest GPU item, is not yet split into expansion and raster.
- The 1080 Ti has not been measured on this route.
- A long recorded drive, v1.3.1 against merge1209, for the under-10 GB residency fix (#4650).
- Two-card frame generation: one card renders, the other (monitor plugged into it) generates the in-between frames,
  as Lossless Scaling does on Windows. On makwa: the 5700 XT renders, the 1080 Ti generates (or the reverse once
  the 1080 Ti is reliable). Bandwidth is not the limit (a 1080p frame is about 8 MB: 0.5-1 GB/s at 60-120 fps
  against about 6.4 GB/s on the x8 port). To find out first: whether lsfg-vk (Linux) can run its frame generation
  on a second card, and AMD rendering with an NVIDIA display under Wine; else the Windows VM.

**Measurement traps found the hard way:**

- An RGP-traced frame runs about 2x slower and changes how queues line up: RGP traces of run 262 said the copy
  queue never held graphics up; the stamps proved it does. Use RGP within one queue, not across queues.
- "The copy queue busy (seen from the PC)" (33f0417) is a CPU thread's view, not card time.
- The card-time line "behind a wait for the copy queue" is attribution by the wait put ahead; the stamps found it
  about right (run 272: 6.5-10 ms; stamps: 6.8-10.5 ms in all).
- The story pulls the player back to the prison at about 281 s of game clock; route waits run on the game clock and
  every route run writes a track (`trackcheck.py`). Void or test runs are marked in `bench.db`'s end reason (263,
  274, 279).
- Change code only on measured data (the user's standing rule): 4675d91 was built on inference and changed nothing.

**Upstream (issue larpcity/larp#417), run by a sub-agent:** PRs #4740 (A, barycentrics fallback, ready; review
answered and the fixes plus a readback test pushed as de137d8), #4741 B, #4742 B2 (mesh hoist), #4743 C, #4744 D
(drafts, still stacked on A's old head d0d643e: rebase awaits the user). Test build and Mesa patches:
`Carl-Llewellyn/larp` release `417-test-2`. Texts: `work/upstream/texts-417/`. No AI attribution anywhere.
Sub-agent leftovers on kermode: `~/larp-build/bary-measure` (a measurement-only switch: never push) and
`~/larp-build/corpus`.

## History, oldest first

### Where the frame goes (last runs, not yet state-gated)

- Run 164 (5700 XT, merged f1fc0ad): 12.6 fps, 79 ms/frame, "the card about 100% busy", the submitting thread
  waiting for the card ~15 ms a frame. Run 162 (1080 Ti) the same shape. **GPU-bound on both cards**: CPU work
  raises fps only once GPU time per frame comes down.
- Both runs still had 16-19k pipelines queued while "in game": not valid baselines.
- Run 164 counted ~107k console-instruction exceptions a second (16.7M total, 19 GB zeroed by `clzero` loops).
- Run 164 (AMD) logged 3,010 vkd3d-proton "Invalidating descriptor heap due to meta command" warnings.

## Measurement first

`bench.py` job kind `measure`: wait for in-world ticks, compile queue empty, a fixed save spot (position via
`larp_game::hooks::Hooks::focus`); then 60 s of frame time, card busy %, per-program card time
(`LARP_CARD_TIMES=1`) and per-thread CPU (perf). Anything else ends the run as invalid.

## Items, in order

| # | Item | Where it is | Expected | Status |
|---|---|---|---|---|
| 1 | `LARP_RT_FALLBACK` (title's own non-RT lighting) | branch `lighting/rt-fallback` d7d9863 | visual; `no-bvh` also saves BVH work | user A/B in progress |
| 2 | `LARP_PATCH_CLZERO` / `LARP_PATCH_WAITS` | branch `perf/console-insn-patch` ca99ac7, from larp-dilih via `gimmzy_fork` | CPU: removes the exception storm | ported, not built; A/B `report` vs `1` |
| 3 | Mesh emulation fast paths: mesh shader run as the vertex shader when threads share nothing; "corner" path (one draw per mesh dispatch, indirect records converted on the GPU) | `refs/cicicitroen__pascal-gtx10` (meshemu, `docs/DESIGN.md`) | GPU: meshemu measured emulation at 31-44% of GPU time; +23% from corner path | the biggest GPU lever on both cards (RDNA1 emulates too) |
| 4 | Top GPU programs by card time | from the first `measure` runs | GPU | after baselines |
| 5 | `target-cpu=haswell` + fat LTO build profile | not in larp | CPU ~+4.6% (foxhound, Windows) | easy |
| 6 | AMD descriptor-heap invalidation by meta commands | vkd3d-proton | AMD CPU/GPU | investigate |
| 7 | CNF's default-on switches (30) | `refs/Oryx89__cnf` | unmeasured by its authors | measure one by one, later |
| 8 | `WINE_MAP` port | `refs-pass1.md` | CPU, large | only if perf shows mapping changes on top |

Already done: RAM at 2666 MT/s (was 2133), CPU governor/AMD power profile set by the bench, mimalloc,
retired objects off the main threads, core placement. Noted for later (user's decision): `mitigations=off`.

Correctness items found alongside (not perf): Darner's particle soft-edge fix (VIctory e29391f; check upstream),
the two 1080 Ti Xid 13 hashes (`tools/linux/README.md`).

## Mesh fast path: feasibility (2026-12-08)

Our emulation (`crates/larp-gpu/src/mesh_emu.rs`, `crates/larp-shader/src/emit/mesh_emu.rs`): per mesh draw a
`cs_6_6` writes indices, vertices and per-primitive values to a buffer, a barrier, then an unpack `vs_6_6` reads
them by `SV_VertexID`. Same three dependent steps meshemu measured at 31-44% of GPU time on a GTX 1080.

Survey of our translations (work/cache/shaders, 93,590 mesh-stage entries = programs x binding variants; random
600 disassembled with dxc): 599 are `cs_6_6` with **no groupshared memory and no barrier**; all use wave ops.
Of 150 broken down: 148 use only `WaveReadLaneFirst` (the translator's scalar registers, uniform per group),
2 add `WaveActiveBallot` + one `WaveActiveOp`.

So meshemu's condition holds for nearly all programs. Plan, in two steps, each measured with `measure`:
1. **VS mode (meshemu v7)**: the compute pass writes only index words (vertex math dead, removed by the
   compiler); the vertex shader is the mesh program itself, run for vertex `t` of group `G` from
   `SV_VertexID = G * max_vertices + t`, `WaveReadLaneFirst(x)` lowered to `x` (uniform per group, and a
   vertex wave mixes groups). Removes the vertex write + read back. Per program: fall back to today's path if
   it has groupshared/barriers or ballot-class wave ops, or its outputs do not link.
2. **Corner mode**: no compute pass; `DrawInstanced(3 * max_primitives, groups)`, each invocation runs the
   program as lane `p` (index outputs only) then as lane `v` (vertex outputs only). One step per mesh dispatch;
   repeats vertex math per corner, so measure against step 1.
Check first: each program writes only vertex `t` / primitive `t` from thread `t` (store addresses).

## Progress (2026-12-08, later)

- **Repeatable runs**: `LARP_ROUTE=spots` + the control gate (game natives: gameplay camera, faded in, no loading
  screen, no switch, 5 s; verified by frames per gate change). Bench holds A until then (skips cutscenes).
  Busy spots chosen from surveys (runs 179/181/182, frames in work/bench/cap-*): work/bench/spots-busy.txt
  (street, towers, overpass, underpass downtown). Each: 20 s settle, 40 s hold (measured), 10 s fixed walk.
- **GPU split (5700 XT, run of 2026-12-07 with LARP_CARD_TIMES)**: graphics queue 80 ms/frame; emulated mesh
  expansion compute 31 ms (39%) in ~3,900 dispatches/frame averaging 8 us (overhead-bound: each did COMMON
  transitions = ALL_COMMANDS drains in vkd3d-proton); other draws 33 ms; compute 9 ms.
- **`LARP_MESH_RING=1`** (branch perf/mesh-ring): per-list output slices, enhanced global barriers compute->vertex
  only. A/B jobs 194-197.
- CPU (1080 Ti run, perf): title-main ~83% busy incl. ~20% larp audio decode; vkd3d_queue 30% in clock_gettime
  (NVIDIA spin); NVIDIA loader thread recompiles pipelines created "with blob" (150 s for 32k). GPU-bound overall.
- Tools: tools/bench/cpuprof.py (perf by function: game via IDA list, larp via PDB), cardtimes.py, survey.py.

### A/B results, 5700 XT, busy spots (street / towers / overpass / underpass, mean fps over 40 s holds)

| arm | runs | street | towers | overpass | underpass |
|---|---|---|---|---|---|
| baseline (gate2) | 183, 185 | 6.40, 6.60 | 7.75, 7.85 | 4.95, 4.95 | 7.74, 8.27 |
| LARP_MESH_RING=3 (shared buffer, stage barriers only) | 187 | 6.67 | 7.52 | 4.92 | 8.48 |
| LARP_MESH_RING=1, 16 MiB per list | 189 | 5.45 | 7.34 | 4.40 | 6.81 |
| LARP_COPY_QUEUE=compute | 190 | 5.45 | 7.20 | 4.72 | 7.86 |
| LARP_COPY_QUEUE=direct | 191 | 6.35 | 7.43 | 4.82 | 7.77 |

- Narrower barriers around the emulated mesh expansion change nothing (mode 3 = baseline): the 23-26 ms of mesh
  time is the expansion work and the ~3,900 dispatches themselves, not the ALL_COMMANDS drains. Next lever there is
  fewer, larger dispatches (batch draws sharing a pipeline) or a cheaper expansion shader.
- Per-list output slices are slower (more VRAM, cache misses); at 256 MiB per list they exhausted the 8 GB card
  and Hyprland aborted (runs 184/186/188). Ring modes stay off; branch perf/mesh-ring kept for reference only.
- Moving the layer's copies off SDMA does not recover the ~6 ms/frame of graphics idle behind copy waits.
- Card zone "mesh <hash>" is the expansion **compute** step alone (bound as compute, named by its pipeline); the
  expansion draw is marked by its targets and sits in "draws". So ~23 ms/frame is ~3,900 dispatches at a per-dispatch
  floor (most < 10 us: launch + the compute<->draw wait each needs), independent of barrier kind. The cure is fewer
  dispatches: run consecutive mesh draws' compute steps back to back behind one barrier (needs the compute steps'
  bindings captured per draw and their inputs unchanged by the draws they are moved ahead of), or the VS fast path
  for mesh shaders whose outputs are per-vertex only (no compute step at all).
- `RADV_PERFTEST=pswave32` is **not usable**: the loading screen renders as white smears (run 192, frame 4096 vs run
  191). The translated pixel shaders assume 64-lane waves, as the compute ones do (cswave32). Dropped.
- 1080 Ti run 193 (route spots + walk, VKD3D_CONFIG=breadcrumbs): Xid 13 TEX LAYOUT again at 05:48:17, about 20 s into
  the first spot's hold, then VK_ERROR_DEVICE_LOST. vkd3d-proton printed **no breadcrumb dump** (no
  `breadcrumb_tracer` lines) on NVIDIA 580; the shader is still unnamed. Next: larp's own DRED-style notes
  (diagnostics `note_op` with device-removed data on) or `LARP_LEAVE_OUT` bisection by pipeline at the street spot.

## Progress (2026-12-09): mesh emulation runs, regions, hoist

What the per-dispatch floor above was, and its cure (5700 XT, RADV, Mesa 26.3.1):

- **Diagnosis (RGP, run 259 overpass trace):** in the main pass, wave occupancy is near 0% while the timeline is packed
  with small events: about 10,000 emulated mesh draws a frame, each expansion dispatch -> barrier -> raster draw.
  The command processor runs them in order, so every draw paid its expansion's whole launch/run/finish latency
  (mean wave 4.5 us). RGP puts barriers at 0.32% of the frame with zero drain: the cost is the chain, not the
  barrier kind (as LARP_MESH_RING=3 already showed). Each dispatch also ended the render pass: RGP's
  render-target view shows about 11,000 compute passes a frame, cutting up the compressed 1280x720 G-buffer.
- Card-time timestamps (LARP_CARD_TIMES) do not distort this. RADV writes them as bottom-of-pipe EOP events with no
  wait (`radv_CmdWriteTimestamp2`; `radv_flush_before_timestamp_write` is set only for Unreal Engine titles).
- **Runs are long:** rebuilt per host list from the prison in-control ops dump, single-record indirect mesh draws
  come in back-to-back groups averaging 18 draws, 76% of draws in groups of 33 or more. Only state setters lie
  between them.
- **`LARP_MESH_RUNS` + `LARP_MESH_REGIONS`** (785aa01): one prep pass a run, and each dispatch its own part of the
  output (region table), so dispatch i+1 no longer waits for draw i. Prison replay c0-1: 84.7 -> 67.3 ms.
- **`LARP_MESH_HOIST`** (1eb50cb): at a run's second draw the title list is split (as at a memory wait, `list.rs`
  `split_for_mesh`). The host list so far stays open and takes the run's later dispatches; the new one takes the
  draws, behind one wait at its start. The run's end closes the list before. Upload blocks keep a copy per host
  list. All three are on by default.
- An upper bound that skipped the dispatch->draw wait (run 260) is **not usable**: the draws read the output before
  it was written, the frame turned to streaks, and the rest of the frame lost its work (ordinary draws -43%).

| AMD, LARP_CARD_TIMES, Tracy | before | hoist | |
|---|---|---|---|
| prison replay c0 (runs 256 -> 261) | 67.3 ms (GPU 58.7) | 41.4 ms (GPU 32.2) | frames match at c1 |
| street (259 -> 262) | GPU 134 ms, mesh 52 | GPU 82 ms, mesh 31 | 6.8 -> 10.0 fps |
| towers | GPU 97, mesh 39 | GPU 57, mesh 19 | 9.2 -> 10.0 fps (CPU-bound) |
| overpass | GPU 147, mesh 70 | GPU 85, mesh 38 | 6.2 -> 7.5 fps |
| underpass | GPU 98, mesh 39 | GPU 42, mesh 15 | 9.1 -> 20.5 fps |

Run 259 (before) was on regions2 (785aa01), not the older baseline. Frames match at every spot. Ordinary draws also
got cheaper (overpass 45 -> 25 ms) once the G-buffer pass stopped being split.

- **The CPU is now the limit downtown:** GPU busy is 54-77% of the frame, and towers sits at about 100 ms with 57 ms of
  GPU work. Next: the CPU side from run 262's Tracy captures, including whether hoisting's extra host lists cost CPU.
- Phase 36 compute (prison RGP's top item) is prison-only: 0 at all four downtown spots.
- Not yet measured on the 1080 Ti (Pascal also emulates mesh shaders: `mesh shaders supported=false`). The plan is an
  A/B of `LARP_MESH_HOIST=0` against the default on the same build.
- Bench: a spots route with `--tracy` takes a Tracy capture per spot (`tracy-run<N>-<spot>.*`, with frame reports), and
  with `--rgp-at S` one RGP trace per spot, S seconds into its hold (40f3749).

### Upload sharing and per-list bind state (4675d91, run 263): no gain

The hoist (run 262) raised the CPU side downtown: per-list submit steps 2 to 15-37 us, lists 200 to 310-450 a frame,
copies 0.3 to 7-12 MB a frame. 4675d91 made the split lists share upload-block copies and keep their own bind state.
Run 263 (`bin-tracy.hoist2`, same route and settings as 262) changed none of those figures: steps per list, lists a
frame and copies stayed the same, so upload blocks are not what the steps are, and the cause is still unmeasured
(the Tracy build does not split steps by source; a diagnostics build's `StepFrom` counters do). Frames match 262 at
every spot (screenshots). Frame time moved by more than the change can explain (underpass GPU busy 42 to 65 ms), so
two route runs of one build are needed to know the run-to-run spread before small changes are judged.

Per-spot CPU split, any run: `tools/bench/cpusplit.py work/profiles/tracy-run<N>-<spot> ...`

### Correction, and the cause found: tables rebuilt at every split (78de72f, run 269)

Run 263 above is void: a cargo build of a PR worktree ran through it (notes in bench.db). A clean repeat of its build
(run 268) is within 4% of run 262 at every spot, so 4675d91 changed nothing and route runs are repeatable when the
machine is quiet. A diagnostics run of it (267, `safecopy` step lines) put the hoist's added steps in one source:
fills for constant views in descriptor tables, 24,000-43,000 a frame (6.5-11.5 MB). A table stands only in its own
part of the title's list and host list, and each split changed both, so every table was rebuilt after every split.
78de72f keeps the part across a split and lets a table built in either list of a split stand in both.

| spot (ms) | frame 268 | frame 269 | GPU 268 | GPU 269 | gap 268 | gap 269 | steps/list |
|---|---|---|---|---|---|---|---|
| street | 95.4 | 89.1 | 78.3 | 76.8 | 17.5 | 12.5 | 27 -> 0.9 us |
| towers | 101.0 | 66.3 | 58.1 | 56.5 | 43.2 | 10.1 | 31 -> 1.0 us |
| overpass | 129.6 | 95.9 | 86.5 | 81.3 | 44.6 | 14.8 | 37 -> 1.0 us |

Copies are back to 0.2-0.3 MB a frame. Frames match 268 at each spot (screenshots). The underpass hold of 268 and 269
is not of the underpass: the story pulls the player back to the prison at about game frame 5300 (route track,
`trackcheck.py`; bench.py now names such spots in the run's end reason).

## Copy queue: what holds the graphics queue (runs 270-279, 2026-12-09)

Scripts: `tools/bench/analysis/` (README). All runs: option A route, 5700 XT.

| run | build | for | result |
|---|---|---|---|
| 270 | `bin-tracy.tables` | game-clock waits, first try | underpass off its spot (prison pull) |
| 271 | `bin-tracy.clock` (52bd364) | baseline, Tracy + card times | table in "Start here" |
| 272 | `bin-diag.copyq` (33f0417) | copies by place and size | 6-13k copies a frame, 75-79% of 256 B or less, about 2% exactly adjacent |
| 273, 274 | `bin-diag.barprobe` | BAR probe | crashed / void (probe bugs, fixed 41fa9ec, 485b44e) |
| 275 | `bin-diag.barprobe` (485b44e) | heap feed over the BAR | +3.2-4.3 ms CPU a frame |
| 276 | `bin-diag.copystamps` (a5b9c22) | copy end stamps | graphics stalled 5.5-8.6 ms while copies ran |
| 277 | `bin-diag.copystamps2` (579029b) | batch start stamps | the stall is execution (5.9-8.5 ms), not queueing (0.2-0.9) |
| 278 | `bin-diag.copybatches` (a4b186d) | per-batch CSV | 157 us/MB, R2 0.84 |
| 279 | same | link at 2.5 GT/s (test) | 681 us/MB, R2 0.98 |

How the conclusion was reached, briefly, with the wrong turns:

- Copies' shape (272): joining across gaps would cut 8-13k copies to about 300, but gap bytes have not been
  announced and may hold a later frame's data: rejected unbuilt.
- Direct writes over the large BAR (275): 7-10 ms of CPU instead of 4-5.7 ms. Later shown to move the same bytes
  over the same bus.
- A fit of the copy queue's "busy seen from the PC" against copies and MB (272) explained nothing (R2 0.18-0.29),
  and an RGP queue-timing parse of run 262 (`rgp_queues.py`) suggested the copies never stalled graphics. Both were
  wrong: the first measures sharing of the GPU, the second ran in frames distorted 2x by tracing.
- Tracy (271): during GPU idle the submitter is mostly in `wait: the line of flights`, and in 58-73% of gaps of 1 ms
  or more at three spots the GPU restarted before the submitter sent anything (work already sent and held).
  No CPU zone marks the restart. Hence the stamps.
- Stamps (276-277): every stretch stamped, the clocks within 1 us. The stall is the batch running.
- Batch fit (278) and the link test (279): bandwidth.

Copy batch card time, run 278 (all four holds): us = 0.13 x copies + 157 x MB + 55 x runs + 100 (R2 0.84).
Per frame at street: 8.3 ms bytes, 1.1 copies, 0.4 runs, 0.6 batches = 10.4 fitted, 10.3 measured.

Bytes a frame (run 278 log, "the copy queue per frame"): fed heap 27.7-34.5 MB, buffer objects 15.7-17.2,
taken buffers 7.6-8.1, pieces 0-2.7. Total 53-62.

Note for the copy path: `copy_send_refs` with `LARP_OPT_COPY_BATCH` puts a global COPY_DEST barrier between runs
in one list; runs cost about 55 us each in the fit (8-11 a frame).
