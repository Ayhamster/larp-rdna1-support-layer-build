# Prior work: running GTA VI on GPUs without mesh shaders / barycentrics (survey, 2026-12-06)

Why: the GTX 1080 Ti (Pascal) has neither mesh shaders nor fragment barycentrics nor ray queries; the RX 5700 XT
(RDNA1) has no mesh shaders (RADV mesh on GFX10.1 hangs the GPU: tested 2026-12-06) and gets barycentrics only from
our patched RADV. This lists who already solved what, so larp ports proven designs instead of redoing them.

larp's base (57b0877 + 177 files) is in none of the 93 mirrored repos, and every fork's versions of the touched files
differ from larp's by 20k+ lines (draw.rs, pipeline/host.rs, indirect.rs, emit/{lower,mod,shader,host}.rs; measured
after victory->larp renames). Nothing cherry-picks: port by hand, following these designs.

| Source | What | Commits | Proven on |
|---|---|---|---|
| yoraudev/VIctory `gpu/mesh-emulation` (upstream; repo now HTTP 451, carried by kalinizer/victory-polaris) | Mesh stage -> `cs_6_6` writing packed vertices + primitives into a shared UAV, then a generated `vs_6_6` unpacking by `SV_VertexID`; culled primitives get a NaN position. Direct `DispatchMesh` chunked by `group_cap`; `ExecuteIndirect(MESH)` via a GPU prep pass that sums group counts and builds a slot map. Cache key VSH2 + mesh-emu converter key. | 9bfe067 (+ merges f1324e8, 7fe7d0e, d62ba28) | Polaris RX 560 XT (world geometry submitted, ~1k-4.5k draws/frame) |
| kalinizer/victory-polaris | Bounded indirect mesh draws, root-view sinks, global mesh pool (survives 16 GB) | 292648e | RX 560 XT |
| GabrieelDuart/GabeGTA6 | Own mesh-as-compute (translator + GPU, direct and indirect); **Pascal emulated barycentrics** for pixel programs drawn after emulated mesh (PS-matched passthrough VS supplies the corner attributes) | 55d34f3, a940c54, da2af1f | **GTX 1060 (Pascal), reaches the world** |
| bymsec/victory-rx580 | Ports of the above + wave64->wave32 lowering of emulated mesh on wave32 hosts (NVIDIA), wave-independent fast path, OOB primitive cull on wave32, 1D console mesh dispatch (X,0,0) -> (X,1,1) (fixed a "beach sand hole"), emulated mesh in the batched indirect clamp, zero-alloc binding arena | ba49f55, a77517c, 1dda3e0 (Pascal bary A/B, `VICTORY_PASCAL_BARY`), b8db406, 0ea0cd4, 3e1b520 | RX 580; GTX 1070 Ti tester |
| avivetech/Leonida, IAmNotSiob/leonida-ce, luizwidmer/palmetto (different codebase: Python translator + C++ runtime) | `--mesh-compute` (slot layout per workgroup, output address in push constants) and `--bary-fallback`; corpus facts: 9,282 mesh shaders, all 128x1x1 wave64, 128/128 outputs, no per-primitive attributes, no task shaders | docs/design.md | GTX 1060 (Pascal) |
| SSTGxf/ScarlettCompat | Rust `mesh-translator` (mesh_compute.rs, bary.rs) | - | - |
| Ray tracing off: kalinizer/victory-polaris `VICTORY_GI_STANDIN_SKIP=1` skips ScreenProbes ray/trace/temporal/filter passes (counter clears kept so indirect args stay initialised); `VICTORY_SKIP_PIPELINES=39f0e9aeb156a61c` (CS_ScreenProbes_ActivateRays) | | | |

## The larp family (same base as ours: merge, don't port)

Stock larp `1c2a608` is byte-identical to our import (0533a0b) in draw.rs, host.rs, pipeline/host.rs, indirect.rs,
emit/{lower,mod,shader,host}.rs. Its forks' commits apply to our tree almost directly.

| Fork | Relevant | Commits |
|---|---|---|
| gamingwithhomie/larp (CNF Build, v1.1.6; the reddit GTX 1650 "custom CNF v1.1.6 non-RT" build is from this) | **UMA memory**: `heapfeed.rs` feeds the title's graphics heap (0x10340000+0xae00000) into one GPU buffer over the async copy queue at the title's announcements (no page guards/diffing/readbacks); `sparse.rs` tiled resources for BVH/position pools/streamed geometry; `texheap.rs` pooled placed textures in 64 MB heaps; disk-backed PSO release (~11.7 GB RAM); Series S mode fixes; pipeline wait budget; never budget-drop one-time LUT pipelines (#335). RT always on when the GPU has it; no non-RT switch upstream. No mesh emulation (targets mesh-capable cards). | 85b5b41 base; see `git log` |
| PhialsBasement/larp-linux | Proton/RADV run scripts; `LARP_RT=0` (no BVH hooks; RQ programs still dropped: same as our LARP_HOST_RT=0); copy batching, heap-table fast paths (LARP_OPT_*) | da92e2d, 309d455, 7c0e769, 75e2987 |
| ka1qux/clancy-larp (from larp-amd a02f916; 34k lines from ours) | heap sizing (CLANCY_HEAP_MB, tiles in own heaps, 32 MB texture heaps), wave64 retry without stall guard | 2201598, 00419f9 |

No larp-family fork has mesh emulation, Pascal barycentrics or a title-level RT-off path (searched GitHub 2026-12-06).
Reddit itself is not fetchable from here (blocked); the build is identified from its own description.

Plan for larp: mesh emulation after yoraudev 9bfe067 (the original, cleanest; closest to larp of the candidates), with
rx580's fixes (1D dispatch, OOB cull, wave32 path) and GabeGTA6 da2af1f for Pascal barycentrics. RT off after
polaris's ScreenProbes skip. Develop and test on the 1080 Ti (a hang there does not take the display down).
