feat(gpu): barycentric fallback for GPUs without SV_Barycentrics (#417)

## Summary
Part of #417. On a GPU without `SV_Barycentrics` (GTX 10 series; RDNA 1 under Windows, #2126), vertex+pixel pipelines whose translated pixel shader reads barycentrics are refused with `E_INVALIDARG` (#1300, #1129). With this PR the translator reads the corner weights, and corners 1 and 2 of constant inputs, from inputs of ours, and pipeline creation puts a generated geometry stage between the title's vertex shader and the pixel shader that writes them.

On its own this doesn't let Pascal or RDNA 1 start: `require_shader_caps` (#2761) still refuses them for missing mesh shaders, the other half of #417. This PR takes barycentrics off that list.

## Should This Land? (Required — see `AGENTS.md` §3)
- **Linked issue & reproduction:** #417 (Pascal refusal data in its thread, #1300). Reproduced on a GTX 1080 Ti (NVIDIA 580, CachyOS, Wine + vkd3d-proton 3.2): without the fallback those pipelines are refused; with it, and mesh emulation from my fork, a 5-minute in-game run refuses no graphics pipelines (the 64 left are ray-query compute).
- **Why this is the simplest fix (no bloat):** the geometry stage is built with the translator's existing DXIL module builder, as the rectangle stage is, and is only attached where the pixel shader reads the emulated inputs. Nothing changes on GPUs that report barycentrics.
- **Project Goal (`goal:*`):** amd-linux-parity (older GPUs)
- **Net cost:** about +690/−7: `emit/bary_gs.rs` (~350 lines plus ~165 of tests), ~90 in `lower.rs`, the rest wiring. A geometry stage per affected pipeline, only on GPUs without barycentrics. No new `unsafe`.
- **New `LARP_*` env vars / settings:** `LARP_EMULATE_BARYCENTRICS=0/1`. The capability decides by default; the override exists to compare the fallback with the native path on a capable GPU (a CI parity test on WARP is the planned follow-up). I'll remove it once that test exists, or now if you prefer.
- **Overlapping open PRs:** #3198 documents RDNA 1 as unsupported and widens exit 78. This is the first step toward making that unnecessary; it doesn't conflict with it.

## Root Cause / Motivation
The console's pixel shaders read per-vertex attributes and barycentric weights, which the translator lowers to `SV_Barycentrics` and `GetAttributeAtVertex`. Both need `D3D12_FEATURE_DATA_D3D12_OPTIONS3.BarycentricsSupported`; without it the driver rejects the pipeline state (`E_INVALIDARG`). A geometry stage sees the whole triangle, so it can supply the same data as ordinary interpolated inputs: weights (1,0,0)/(0,1,0)/(0,0,1) at the three vertices, and corners 1 and 2 of each constant input copied to every vertex (corner 0 is the input itself, at the provoking vertex).

## Shader / Pipeline Cache Impact
- [ ] **NONE**
- [ ] **PARTIAL**
- [x] **FULL** — `larp-shader` sources change and the emulation flag is in the translation key. On GPUs with barycentrics the emitted DXIL is unchanged: every new path is behind the flag, which is off there.

## Before / After Evidence (Required for `perf`, `shader`, or `gpu` PRs)
- **Measured impact:** GTX 1080 Ti: the VS+PS pipelines refused in #1300 are created; 0 graphics refusals in a 5-minute in-game run (fork build with this code plus mesh emulation). Cost on GPUs with barycentrics: none (path not taken).
- **Shader / GPU spec check:** the geometry stage is per triangle with no wave or lane operations, so wave32 NVIDIA and wave64 AMD are unaffected. The generated stage passes the DXIL validator (`dxil.dll`) in the new unit tests.

## Target Track & Risk Scope
- [x] Safe for **Windows NVIDIA [Stable]** (`main`) — gated on the capability, which every supported GPU reports
- [ ] AMD-specific (vendor-gated or targets `amd-test`)
- [ ] Linux / Proton-specific (gated behind `on_wine()` or `linux/` scripts)

## Testing & Verification
- [x] New regression / unit test added: `bary_gs::tests` (3; the generated stage is DXIL-validated, and a vertex shader without a position is refused) and `host::barycentrics_are_emulated_only_where_missing_or_asked`
- [ ] `cargo test --workspace` passes (`0` failed): all pass except 7 `larp-shader` GPU tests that fail identically on unmodified `main` on a GTX 1080 Ti (listed in a comment below); CI's WARP run is the reference
- [x] `cargo check --workspace --features diagnostics` passes
- [x] `cargo build --release -p larp` succeeds
- [x] Tested in-game on hardware: GTX 1080 Ti, NVIDIA 580, CachyOS, Wine + vkd3d-proton 3.2 (fork build with the same code plus mesh emulation, since `main` exits at startup without mesh shaders)

## PR Quality & Hygiene Checklist
- [x] Focused on **one** clear fix or feature (no unrelated refactors, mega-PR bundles, or unreviewed AI dumps)
- [x] Every changed line reviewed by the author; no duplicate dependencies or broken `locales/*.json`
- [x] No binary files (`.exe`, `.dll`, `.pdb`), copyrighted game assets, dumps, or third-party repack links
- [x] Any `linux/*.sh` / `linux/*.env` edits use pure **LF** line endings (none)
- [x] Preserves native Windows PSO blob scoping in `crates/larp-gpu/src/pipeline/blobs.rs` (PR #376): the new stage's blobs get their own name, `graphics barycentrics`

Credit: the pixel-side emulation follows GabrieelDuart/GabeGTA6 `da2af1f` (GPL-3.0-or-later).
