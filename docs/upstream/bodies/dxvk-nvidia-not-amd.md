fix(gpu): an NVIDIA card DXVK reports with AMD's vendor id is not AMD

## Summary
Under Wine/Proton, DXVK's DXGI reports an NVIDIA card with AMD's vendor id (`0x1002`) unless NVAPI is enabled (DXVK's `dxgi.hideNvidiaGpu`). `Host::is_amd()` checks the vendor id only, so on those setups an NVIDIA card is taken for AMD and the AMD-only breakable-glass prepass workaround (`amd_glass_left_out`) drops that prepass on NVIDIA too.

`is_amd()` now also requires that the adapter's description does not name NVIDIA. DXVK changes only the vendor id, so the name still identifies the card.

## Should This Land?
- **Linked issue & reproduction:** No existing issue. Reproduced on current `main`'s code path with a GTX 1080 Ti under Wine + DXVK 3.2 DXGI + vkd3d-proton (no NVAPI). From `play.log`:
  ```
  INFO larp_gpu::host: host device: selected high-performance adapter adapter=NVIDIA GeForce GTX 1080 Ti vendor=0x1002 vram_mb=11264
  INFO larp_gpu::pipeline::make: pipeline: left out pipeline=c44d456efa392666c530322c488389d6 reason="AMD amdxc64 breakable-glass prepass crash workaround (LARP_AMD_GLASS_PREPASS=1 keeps it)"
  ```
  This applies to any NVIDIA card under Proton without NVAPI, not just Pascal.
- **Why this is the simplest fix (no bloat):** One pure helper (`amd_adapter(vendor, description)`) that `is_amd()` calls. No new switches, and nothing changes on Windows, where the vendor id is real.
- **Project Goal (`goal:*`):** `goal:amd-linux-parity`
- **Net cost:** +35 / -2 lines in `crates/larp-gpu/src/host.rs`: the helper plus 3 unit tests. No `unsafe` beyond the existing `GetDesc1` call, and no hot-path work (`is_amd()` is read once and cached).
- **New `LARP_*` env vars / settings:** None
- **Overlapping open PRs:** None found (searched `vendor`, `hideNvidiaGpu`, `DXVK nvidia`).

## Root Cause / Motivation
`amd_glass_left_out` caches `host().is_amd()`, and `is_amd()` was `VendorId == 0x1002`. DXVK spoofs that vendor id for NVIDIA cards when NVAPI is off, so the AMD driver workaround fired on NVIDIA.

## Shader / Pipeline Cache Impact
- [x] **NONE**: does not modify `crates/larp-shader/`, `shaders/`, `crates/larp-gpu/src/shader_cache.rs`, or blob keys
- [ ] **PARTIAL**
- [ ] **FULL**

## Before / After Evidence
- **Measured impact:** Before: the glass prepass pipeline is left out on a GTX 1080 Ti under Wine (log above). After: `is_amd()` is false for that adapter, so it is made. No performance claim.
- **Shader / GPU spec check:** No shader or D3D12 call changes.

## Target Track & Risk Scope
- [x] Safe for **Windows NVIDIA [Stable]** (`main`): the vendor id is real there, so the result is unchanged
- [ ] AMD-specific
- [x] Linux / Proton-specific: only changes the result when the vendor id is `0x1002` and the name says NVIDIA

## Testing & Verification
- [x] New regression / unit test added (`amd_adapter_tests`: AMD card, NVIDIA card under DXVK's vendor id, other vendors)
- [ ] `cargo test --workspace` passes: cross-built for `x86_64-pc-windows-msvc` and run under Wine. Every crate passes (including `larp-gpu`: 424 passed, 0 failed) except `larp-shader --lib`, whose binary aborts on this machine when one of its tests opens a GPU device it has no permission for under Wine. This PR does not touch `larp-shader`.
- [x] `cargo check --workspace --features diagnostics` passes
- [x] `cargo build --release -p larp` succeeds
- [x] Tested in-game on hardware: GTX 1080 Ti, NVIDIA 580.x, CachyOS, Wine + DXVK 3.2 DXGI + vkd3d-proton 3.2. That run used a local fork carrying the same check.

## PR Quality & Hygiene Checklist
- [x] Focused on **one** clear fix
- [x] Every changed line reviewed by the author
- [x] No binary files, game assets, dumps, or repack links
- [x] No `linux/*.sh` / `linux/*.env` edits
- [x] Preserves native Windows PSO blob scoping in `crates/larp-gpu/src/pipeline/blobs.rs` (PR #376)

