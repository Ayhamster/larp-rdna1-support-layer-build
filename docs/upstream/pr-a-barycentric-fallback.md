# PR A: barycentric fallback (upstream #417)

Local record, never sent upstream. Branch `pascal/barycentric-fallback` (commit `7ab6f75`, based on upstream
`3e6c00c`), pushed to `Carl-Llewellyn/larp`, worktree `../pr-a`. **No PR opened yet**: see "Before opening".

## What it does

On a GPU that reports no `SV_Barycentrics` (`D3D12_OPTIONS3.BarycentricsSupported == false`: GTX 10 series, RDNA 1
under Windows), translated pixel shaders that read barycentrics make pipelines the driver refuses (`E_INVALIDARG`).
With the fallback:

1. **Translator** (`crates/larp-shader/src/emit/lower.rs`): `barycentric()` and `vertex_input()` read ordinary
   inputs of ours instead of `SV_Barycentrics` / `attributeAtVertex`:
   - `LARPBARY` (x, y, z = weights of corners 0, 1, 2), interpolated in the console's mode;
   - `LARPV1_<name>` / `LARPV2_<name>`: corners 1 and 2 of a constant input (corner 0 is the input itself, the
     provoking vertex). `emulated_row()` places them past the last input row (max 32).
2. **Geometry stage** (`crates/larp-shader/src/emit/bary_gs.rs`): `barycentric_gs(vs, ps)` builds a DXIL GS that
   passes each triangle through unchanged and writes every pixel input. It takes ordinary inputs from the vertex
   output with the same semantic, writes the corner weights, and copies corners 1 and 2. `psv_input_interps` (moved
   here from our `mesh_emu.rs`) reads the pixel shader's interpolation modes from its `PSV0`.
   `reads_emulated_barycentrics(ps)` says whether a pixel shader needs it.
3. **Pipeline creation** (`crates/larp-gpu/src/pipeline/host.rs`): for triangle pipelines whose pixel shader reads
   our inputs, the GS is attached. The blob name is `graphics barycentrics`, so it never collides with
   `graphics rectangles`. The rectangle stage wins where both would apply (a known gap, as on our fork).
4. **Host** (`crates/larp-gpu/src/host.rs`): the decision (`barycentrics_emulation`: capability, then
   `LARP_EMULATE_BARYCENTRICS=1/0`) is made at device creation, beside the wave-size probe. `require_shader_caps`
   (upstream #2761) no longer counts emulated barycentrics as missing. **A GPU without mesh shaders is still refused
   at startup**, so on upstream this PR alone does not let Pascal or RDNA 1 start.
5. **Cache**: the flag is in the global translation key (`shader_cache.rs`), and `bary_gs.rs` is in
   `larp_shader::sources()`. Upstream calls that "Cache: FULL": any `larp-shader` source change makes everyone
   translate once. On a GPU with barycentrics every new path is behind `barycentrics_emulated()` (false), so the
   translations are the same as before apart from that one-time re-key.
6. **Docs**: `LARP_EMULATE_BARYCENTRICS` row in `docs/environment-variables.md`, described as a debug override whose
   use is to compare the fallback with the native path on a capable card.

Credit: the pixel-side emulation follows GabrieelDuart/GabeGTA6 `da2af1f` (GPL-3.0-or-later per its `Cargo.toml`; the
GitHub repo is gone, our mirror is `refs/GabrieelDuart__GabeGTA6`). That repo fed the inputs from mesh emulation;
the geometry stage for title vertex shaders is ours (fork commit `951bcc8`).

## Tests and checks (2026-12-08, all on makwa)

| Check | Result |
|---|---|
| `cargo xwin check --workspace --all-targets` | clean |
| `cargo xwin check --workspace --features diagnostics` | clean |
| `cargo xwin build --release -p larp` | builds |
| New tests `bary_gs::tests` (3) | pass; the GS passes **real DXIL validation** (`dxil.dll` from `tools-src/dxc-win`) |
| New test `host::barycentrics_are_emulated_only_where_missing_or_asked` | passes |
| Workspace tests, scratch Wine prefix | all crates pass except `larp-shader --lib`, whose GPU tests find no D3D12 device there |
| `larp-shader --lib` on the 1080 Ti (game prefix, vkd3d-proton) | 54 passed, 7 failed, 5 ignored |
| Same on unmodified upstream `3e6c00c`, same card | 51 passed, **the same 7 failed**, 4 ignored |

The 7 failures are upstream's, on Pascal: `buffer_tests::gpu::{d16_data_of_integer_views..., normalized_buffer_formats_*
(2), normalized_codes_truncate...}` and `lower::perm::tests::gpu::{indexed_read_* (2), perm_b32_...}`. Worth looking at
for PR C (32-lane/NVIDIA) or as their own upstream bug.

### Reproduce

```sh
cd ../pr-a
# build + check (bash: env.sh resolves its paths only under bash)
bash -c '. ../src/tools/linux/env.sh; export XWIN_CACHE_DIR=$HOME/.cache/cargo-xwin CARGO_TARGET_DIR=../pr-target
  cargo xwin check --target x86_64-pc-windows-msvc --workspace --all-targets'
# unit tests with real DXIL validation (LARP_DXIL set: the validator must load, or the test fails)
bash -c '. ../src/tools/linux/env.sh; export XWIN_CACHE_DIR=$HOME/.cache/cargo-xwin CARGO_TARGET_DIR=../pr-target \
  CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine WINEDEBUG=-all WINEPREFIX=<scratch prefix> \
  LARP_DXIL="Z:\\home\\carl\\git\\larp\\tools-src\\dxc-win\\bin\\x64\\dxil.dll"
  cargo xwin test --target x86_64-pc-windows-msvc -p larp-shader --lib bary_gs'
# larp-shader GPU tests: only on the headless 1080 Ti (never the AMD card driving the display)
../src/tools/linux/nvidia.sh run env WINEDEBUG=-all WINEPREFIX=$PWD/../work/prefix \
  VKD3D_FILTER_DEVICE_NAME="1080 Ti" DXVK_FILTER_DEVICE_NAME="1080 Ti" wine <larp_shader-*.exe>
```

Pitfalls found:
- `env.sh` sourced from zsh resolves wrong paths (`LARP_SRC=/home/carl/git`, no `dxc`): always source it under bash.
- The scratch prefix has no vkd3d-proton: GPU tests report "no SM 6.6 device". The game prefix has it.
- Run unfiltered, those GPU tests went to the AMD card and the run stalled with no output. Run them on the
  1080 Ti only.
- Your global git credential helper points at a deleted `/tmp/filmcraft-gh-cli...` gh. Push with
  `git -c credential.helper= -c "credential.helper=!$(command -v gh) auth git-credential" push`, or fix it once with
  `gh auth setup-git`.

## In-game evidence (from our fork, which carries the same code plus mesh emulation)

Upstream with only this PR can't start on either card (no mesh shaders), so in-game evidence comes from `master`:
- 1080 Ti, runs 161/162 (`f1fc0ad`): `barycentrics=false emulated=true`. Refused: **64**, all ray-query compute, with
  no graphics refusals. In-game 6.9 fps at 1080p.
- 5700 XT with stock Mesa (no barycentrics, so the fallback is on): **jobs 175–177 queued, not yet run**, because
  `work/bench/pause` (made by hand at 00:28 on 12-08) holds the queue. With our patched RADV (native barycentrics)
  it's run 164: 64 refused, 12.2 fps.

## Before opening

1. Get the 5700 XT stock-Mesa result (needs the bench pause lifted). If it holds, it supports the RDNA 1 claim.
2. Wait for a maintainer on #417: we asked whether A or B goes first. Because A alone does not let any card start on
   upstream, the honest pitch is "A removes one of the two missing capabilities; B is the other". If they want B
   first, A waits.
3. Then open it with the body below.

## PR body

Ready in [bodies/barycentric-fallback.md](bodies/barycentric-fallback.md), in upstream's full template. Send it
with `tools/upstream/pr.sh open pascal/barycentric-fallback` once the "Before opening" items are done.

## Changes since the first build

- 2026-12-08: dropped the `#[ignore]`d `barycentric_gs_corpus` test from the PR. It read three undocumented
  `LARP_GS_*` variables, which `pr.sh check` flagged; upstream has no env-driven corpus tests. It stays on our
  `master`. Lines wrapped to 100 columns as rustfmt would.
