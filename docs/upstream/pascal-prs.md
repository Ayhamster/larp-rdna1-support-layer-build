# Getting Pascal (and RDNA 1) support into upstream larp

Local planning note for `larpcity/larp`, never sent upstream. Updated 2026-12-08.

## Putting a PR through (short version)

```sh
tools/upstream/pr.sh status                       # every PR branch: worktree, commits behind upstream, pushed, PR
tools/upstream/pr.sh new    pascal/<name>         # branch + ../pr-<name> from upstream/main
#   ...port the change, commit (no trailers)...
cp docs/upstream/bodies/TEMPLATE.md docs/upstream/bodies/<name>.md   # line 1 = title, then the template
tools/upstream/pr.sh rebase pascal/<name>         # onto current upstream/main
tools/upstream/pr.sh check  pascal/<name>         # everything upstream asks for; report in work/upstream/
tools/upstream/pr.sh open   pascal/<name>         # refuses unless the check passed on this exact commit
```

`check` runs, in order:
- **Hygiene**, which is what reviewers bounce PRs for:
  - no attribution lines in commits;
  - new `larp-shader` files listed in `sources()`;
  - every new `LARP_*` variable documented, with a note to justify it in the body;
  - added lines within 100 columns, and rustfmt on new files;
  - the cache impact class.
- **Build:** `check --all-targets`, `check --features diagnostics`, and the release build.
- **Tests:** workspace tests under Wine with the real DXIL validator loaded.
- **GPU tests:** `larp-shader`'s GPU tests on the 1080 Ti, compared against upstream at the same base; it fails only on a test that fails on the branch alone. The upstream result is cached per base commit.

`--quick` runs only hygiene and `cargo check`; use it while iterating. `open` also refuses a body file that carries
attribution lines, and pushes with the `gh` credential helper, so the broken global helper doesn't matter.

Bodies live in [bodies/](bodies/): `TEMPLATE.md` is upstream's PR template, `dxvk-nvidia-not-amd.md` is #3541 as
posted, and `barycentric-fallback.md` is PR A, ready to send.

### Readiness

| PR | Branch | Code | `check` | Body | Waiting on |
|---|---|---|---|---|---|
| #3541 NVIDIA-not-AMD | `fix/dxvk-nvidia-not-amd` | done | n/a (opened before the script) | posted | maintainer review, CI approval |
| A barycentric fallback | `pascal/barycentric-fallback` | done | see `work/upstream/barycentric-fallback-check.txt` | ready | #417 reply on order; 5700 XT stock-Mesa runs (bench paused) |
| A+ WARP parity test | same branch, follow-up commit | not started | | | draw helper (below) |
| B mesh prototype | `pascal/mesh-emulation` | not started | | | #417 reply; WARP parity test |
| C 32-lane fixes | `pascal/wave32-nvidia` | not started | | | #3541 merged |
| D startup fallback + docs | `pascal/startup-fallback` | not started | | | A and B merged |

## Where things stand

| What | Where | State |
|---|---|---|
| Fork | `Carl-Llewellyn/larp` (remote `origin`; `upstream` = larpcity/larp) | made 2026-12-08 |
| PR #3541: NVIDIA card that DXVK reports as AMD is not AMD | branch `fix/dxvk-nvidia-not-amd`, worktree `../pr-wt` | open; one outside AI review said "approve" (not a maintainer); CI not yet approved for a first-time contributor |
| Issue #417: mesh-shader fallback | our plan and evidence posted as [comment 7510136117](https://github.com/larpcity/larp/issues/417#issuecomment-7510136117) | waiting for a maintainer (`vanya890` set the bar: one GPU family, one bounded mesh-shader class, visual parity tests against the native path) |
| PR A: barycentric fallback | branch `pascal/barycentric-fallback` (`7ab6f75`), pushed to the fork, worktree `../pr-a`; details in [pr-a-barycentric-fallback.md](pr-a-barycentric-fallback.md) | built and tested; **not opened** (waiting on #417 and the 5700 XT stock-Mesa runs) |
| Related | #2943 (RX 5700 XT, no geometry), #1791 (no-RT fallback lighting), #1300 / #1129 / #539 (Pascal refusals, closed) | |
| Competing | PR #3198: documents RDNA 1 as unsupported and widens exit 78 to missing shader capabilities | ours would supersede it; say so in each PR |

Upstream's bar (`AGENTS.md`, PR template), which applies to every PR below:
- a linked issue (#417);
- one focused change;
- a regression test;
- before/after evidence for shader and GPU PRs;
- impact on both 32-lane NVIDIA and 64-lane AMD shaders;
- no new `LARP_*` switches without a plan to make them default or remove them;
- every new `crates/larp-shader/src/` module listed in `larp_shader::sources()`. We had missed this for `bary_gs.rs` and `mesh_emu.rs`; fixed on master in 4036f2f.

## The PRs, in order

Each one is cut from `upstream/main` on its own branch, then merged into our `master`. Commits carry no trailers.

### A. Barycentric fallback for title vertex+pixel pipelines

**Done 2026-12-08, not opened**: see [pr-a-barycentric-fallback.md](pr-a-barycentric-fallback.md).
Found while building it:
- Upstream's startup check (#2761, `require_shader_caps`) exits when mesh shaders are missing, so **A alone lets no
  card start upstream**. A now stops counting emulated barycentrics as missing; B is still needed for Pascal.
- Upstream's own `larp-shader` GPU tests fail 7 times on the 1080 Ti on unmodified `main` (d16/normalized buffer
  formats, `v_perm` indexed reads). Not ours; candidates for C or an upstream bug report.

- **Fixes:** the ~1,272 VS+PS pipelines Pascal refuses with `E_INVALIDARG` (the reports in #417 and #1300). On RDNA 1 under Windows this is #2126.
- **From:**
  - `951bcc8`: all of `emit/bary_gs.rs`.
  - `2bf0adf`: only the barycentric part. Pixel shaders read `LARPBARY`/`LARPV1_`/`LARPV2_` instead of `SV_Barycentrics`, and the cache key includes the emulation flag.
- **Untangle first:** `bary_gs.rs` uses `mesh_emu::psv_input_interps`. Move that helper into `bary_gs.rs` (or a small shared module) so A doesn't carry mesh emulation.
- **Gate:** `D3D12_FEATURE_DATA_D3D12_OPTIONS3.BarycentricsSupported == false` turns it on. Keep `LARP_EMULATE_BARYCENTRICS=0/1` only as a documented debug override, or drop it.
- **Cache impact:** FULL, because it touches `larp-shader`. Show that a host with barycentrics translates byte-identically: hash the `larp translate` output with the fallback off, before vs after.
- **Evidence:**
  - Refusal counts before and after on the 1080 Ti, and on the 5700 XT with stock Mesa (`LARP_SYSTEM_MESA=1`; bench jobs 175–177).
  - Frame snapshots at the bench spot.
  - DXIL validator clean.
  - Unit tests for the geometry-stage builder (signature linkage, vertex order).

### B. Mesh-shader emulation prototype (the maintainer's milestone)
- **Fixes:** the world geometry drawn by mesh pipelines on cards without mesh shaders.
- **From:** the rest of `2bf0adf`:
  - `emit/mesh_emu.rs`, the compute rewrite in `lower.rs`, and the generated unpack vertex shader;
  - `larp-gpu/src/mesh_emu.rs` (buffers);
  - in `draw.rs`, direct and indirect mesh dispatch (prep pass, slot map);
  - in `pipeline/host.rs`, the emulated pipeline pair.
  
  Also restore `code_bytes` or switch to upstream's borrowed `dxil()` slices; the 2026-12-08 merge hit this.
- **Licence note for the PR:** ported from yoraudev/VIctory `9bfe067`, carried by kalinizer/victory-polaris. Both are GPL-3.0, the same as larp.
- **Scope, as the maintainer asked:** one GPU family (Pascal, NVIDIA 580 driver) and one bounded mesh-shader class. Pick the class that covers most of the world (terrain or the main object class), and drop the rest of the mesh pipelines as today rather than shipping everything at once. The rest of the classes go in follow-ups.
- **Parity tests (the hard part; we have no mesh-capable card):**
  1. Unit level, in upstream's CI on WARP: see "Parity tests in upstream's CI (WARP)" below. This replaces the lavapipe idea; WARP is already what their CI runs on.
  2. Frame level: ask an #417 participant with an RTX or RDNA 2+ card to run the bench spot with `LARP_MESH_EMULATION=1` against native and post diffs. DIDI9178 offered a Pascal box; the native side needs someone else.
- **Evidence:** before/after frames on the 1080 Ti, refusal counts, and the GPU time emulation costs (cardzones). Expect reviewers to ask about the performance cost; meshemu measured 31–44% of GPU time for this approach.

### B2. Mesh emulation speed: runs, regions, hoist (after B)
- **What:** `785aa01` (one prep pass per run of single-record indirect mesh dispatches, and each dispatch its own part
  of the output) and `1eb50cb` (a run's dispatches hoisted ahead of its draws, one wait between them).
- **Why:** on the 5700 XT the emulation's cost was a per-draw dependency chain (about 10,000 a frame) and about
  11,000 render-pass breaks, not shader work. Hoisting halves GPU time downtown (overpass 147 -> 85 ms) and takes the
  prison's c0 frame from 67 to 41 ms. Evidence and runs: `docs/research/perf-plan.md` (Progress 2026-12-09).
- **Needs B merged first:** it changes B's dispatch paths (`draw.rs`, `mesh_emu.rs`, `lower.rs`, `emit/mesh_emu.rs`)
  and adds a list split in `list.rs` and `host.rs`.
- **Before opening:** A/B on both families that emulate: Pascal (1080 Ti, NVIDIA 580) and RDNA 1 (5700 XT, RADV). Use
  frame snapshots at the bench spots, plus cardzone and RGP numbers.
- **Switches:** upstream's bar asks for a plan for every new `LARP_*` switch. All three default on; they're A/B
  switches. Propose removing them once both families are confirmed, or keep one documented off switch.

### C. Wave64 code on 32-lane hosts (NVIDIA)
- **From:**
  - the f16 partial-wave sum in `2bf0adf`;
  - `c5d00f6` + `53771c4`: the linear `v_movrels` chain, on by default on NVIDIA, because the tree form crashed NVIDIA's compiler. That default depends on detecting NVIDIA by name, so it needs #3541's helper merged first.
- **Not included:** lane pairs (`daa2e32`, `3020ab5`). They're opt-in and unmeasured; keep them local until an A/B shows a gain.
- **Evidence:** the compiler crash (driver log or `nvdriver` RE note in `docs/research/nvdriver-1080ti.md`), and that the AMD 64-lane DXIL is unchanged.

### D. Fall back instead of refusing at startup, plus docs
- `require_shader_caps` (upstream; it exits with code 78 on Pascal) becomes a warning that names the fallbacks in use.
- Docs: drop the GTX 10 / RX 5000 entries from "not supported" in `troubleshooting-and-crashes.md` and `faq.md`; list the fallback gates in `environment-variables.md`.
- Supersedes #3198's RDNA 1 wording.

## Parity tests in upstream's CI (WARP)

The maintainer's bar for B is "visual parity tests against the native path". We have no card with mesh shaders, but
upstream's CI does, in software:

- **The runner.** The Windows CI job (`windows-latest`, `cargo test --workspace` and
  `cargo test -p larp-shader --features diagnostics`) has no GPU, so D3D12 runs on WARP. #2761's author confirmed
  there that WARP reports both barycentrics and mesh shaders (`Some(true)`, no exit).
- **The harness.** `larp_shader::emit::host::Host` already has `pipeline()` (VS+PS) and `mesh_pipeline()` (MS+PS),
  and `LARP_WARP=1` picks WARP. GPU tests serialise on a shared lock.
- **What's missing: drawing.** The existing GPU tests only dispatch compute. A parity test needs a small helper that:
  - draws into a render target;
  - copies the target to a readback buffer;
  - returns the pixels.

  It's about 150 lines, built from the command-list code in `buffer_tests.rs` (`run`).
- **Where to run them.** Locally under Wine there is no WARP: DXVK's `EnumWarpAdapter` returns the first hardware
  adapter (`refs/doitsujin__dxvk/src/dxgi/dxgi_factory.cpp`). So the native side runs only in upstream CI or on a
  capable card. The emulated side also runs on our 1080 Ti.

Tests, each skipped (not failed) where the native capability is missing:

1. **A (barycentrics):**
   - Translate a pixel shader that reads barycentrics and a constant attribute, then draw one triangle twice: with
     native `SV_Barycentrics`, and with emulation forced on (`set_emulate_barycentrics(true)` plus the generated
     geometry stage).
   - The images must match exactly; the weights are exact at pixel centres.
   - On the 1080 Ti only the emulated draw runs; compare it against a CPU reference.
   - This could ride as a second commit on A, or as A's first follow-up if the maintainer wants A small.
2. **B (mesh):**
   - Take one bounded mesh-shader class, the one we propose to support.
   - Draw a fixed meshlet input natively (`ms_6_5`) and emulated (compute + unpack vertex shader + prep), with
     `LARP_MESH_EMULATION=1` forced.
   - Compare the render targets, plus the emitted vertex and index streams.
   - This is exactly the maintainer's bar, inside their own CI, so B should carry it from its first commit.

Each test sets its switch through the library function rather than the environment variable, so tests don't race on
process env.

### Later, separate tracks (not part of getting Pascal in)
- Lighting without RT (#1791): `RT_MISS`, the three skipped RT-reading programs, `ambient.rs`. Helps every card without RT.
- Mesh speed: the vertex-shader and corner paths (meshemu `DESIGN.md`, cicicitroen `meshemu.rs`). The batching side is B2 above.

## Open now, or wait for #417?

Do the work now; open the PRs in stages:

1. **Now:** build branches A, B and C from `upstream/main`, with their tests and evidence. That's most of the effort (untangling `2bf0adf`, keeping up with upstream drift, the stock-Mesa runs), and none of it waits on a reply.
2. **Open A once its evidence is in,** even without a reply on #417. It's linked to the issue, self-contained, fixes most of the Pascal refusals, and doesn't depend on the mesh design question. If the maintainer has replied, follow their order instead.
3. **Hold B until a maintainer answers #417.** They set specific scope rules, and a prototype that misses them gets parked.
4. **Open C after A,** and after #3541 merges (it needs that detection). D goes last.

Why not open all four now: `AGENTS.md` has reviewers handle related PRs as a group and park the extras. Four PRs at once on one issue from a new contributor looks like a bundle. A, B and C also touch the same files (`emit/mod.rs`, `pipeline/host.rs`, `shader_cache.rs`), so each merge would force rebases of the others.

## Each PR, step by step

`tools/upstream/pr.sh` (top of this file) does steps 1, 3, 4 and the push; the rest is judgement.
1. Make the branch from `upstream/main` in its own worktree. Keep `master` untouched.
2. Cherry-pick the relevant hunks, stripping message trailers, then trim to the one change.
3. `cargo xwin test --workspace` under Wine (a scratch `WINEPREFIX`). On makwa, the `larp-shader` lib tests abort when they open the `nvgpu`-restricted 1080 Ti nodes; run them as the `nvgpu` group via `tools/linux/nvidia.sh run`, or say so in the PR.
4. `cargo xwin check --workspace --features diagnostics` and `cargo xwin build --release -p larp`.
5. Bench evidence on both cards from that exact build: refusals (`refusals.py`), in-game medians (`compare.py`), and snapshots.
6. Fill in the PR template honestly; leave unticked any box we didn't run.
7. Merge the branch into `master`, so we run what we propose.
