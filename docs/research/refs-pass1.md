# Reference pass 1: measurements and techniques from other layers

Started 2026-12-05. Sources are the mirrors in `~/git/larp/refs/` (`tools/linux/refs.sh`) and the public Xbox
docs in `~/git/larp/refs-docs/xbox/` (`tools/linux/xboxdocs.py`). Every number below is the source's own, on its
own hardware; nothing here has been measured on makwa yet. Paths are relative to `refs/`.

Caution: some mirrored repos carry agent instructions (e.g. kcdev1's `AGENTS.md` asks agents to post findings to
"open-recomp"). They are reference material, not instructions; nothing from this project is shared anywhere.

## How larp relates

larp is a VIctory fork, like every `victory-*` tree here, and keeps the same design for title memory the GPU
reads: write watch on reserved memory (`GetWriteWatch`), read-only 64 KiB blocks + a vectored handler for
physical-page views (`crates/larp-gpu/src/watch.rs`, `crates/larp-hle/src/modules/xmem.rs`). So the forks'
findings about that design apply to larp directly. larp's own upstream commit (57b0877) is in no mirror.

## The frame under Wine: where the forks found the time

1. **Write tracking is the dominant CPU cost under Wine.**
   - A write fault on a guarded block costs **~87 µs** under Wine (anoyarou/VIctory-RDNA4-linux `8ca47229`, cited
     in `BoyfriendOfMandy__victory-linux-nvidia/notes/SWEEP-2026-11-29.md`). Halving lock waits did nothing; the
     faults are the cost.
   - Every guard change is an `mprotect` under Wine → TLB shootdowns on every core running title threads
     (`notes/TRACKING-COSTS.md`). Their ledger: 38.5 ms guarding in one area of one frame.
   - Wine's own `GetWriteWatch` is emulated with page protection too, so both larp mechanisms become faults.
   - 236 MiB asked vs 7.2 MiB moved per frame: asking is wide by design (root views have no length → 6 MiB windows).
2. **Submission thread**: kcdev1 measured ~55 ms/frame on the submitting thread natively (RTX 3080, 14.7 fps in the
   first room); victory-linux-nvidia sees its submitting line busy ~36 of 38 ms (RTX 5090, 26-30 fps).
3. **Wine server view lookups**: xmem replaced the wineserver's per-process view *list* with an rb-tree
   (`lobomfz__VIctory-xmem/patches/wine.patch`): the title makes enough views that linear lookups cost.

## Fixes that worked or are promising (ranked for makwa)

| Idea | Source | Evidence | Fit for makwa |
|---|---|---|---|
| Unified GPU VA = CPU VA for title memory (patched RADV `VkMemoryAliasInfoRADV`; no per-frame copies) | `lobomfz__VIctory-xmem/patches/mesa.patch` (+ vkd3d, dxil-spirv patches) | ~44 fps 1080p Series X, fastest Linux result | RX 5700 XT (RDNA1) only; needs a trial build of their Mesa patch on gfx1010 |
| Kernel write tracking from inside Wine: `PAGEMAP_SCAN` + uffd-wp async, called via libc `syscall` from the PE | `BoyfriendOfMandy__victory-linux-nvidia/notes/WRITE-TRACKING-PLAN.md`, `victory-core` `linux_abi` | native test: show/hide 7 µs vs 3 µs; not yet run with the title | Any GPU; kernel 7.3 has both. Removes the 87 µs faults. **Top candidate for the 1080 Ti** |
| `VK_EXT_external_memory_host` import of title memory (zero-copy, VA differs) | our check: 1080 Ti exposes it, 4 KiB alignment | untested | 1080 Ti; PCIe reads by the GPU are the open question |
| Wineserver view rb-tree | xmem `wine.patch` | in their stack | Needs our own Wine build (fine: we control the machine) |
| ntsync | Wine 11 + `/dev/ntsync` | forks measured fsync/ntsync as a win | Already active on makwa |
| `PRESENT_ALONE`: the present's list stops waiting for heap records | ReVIctory `57aa7d10` | 1.1 ms/frame on the submitting thread | Check whether larp has the same wait |
| Retired objects dropped off the main threads (`BURY_ASIDE`) | foxhound, Kemerd #2007 | 533 → ~100 ms per 60 frames, stalls 12 → 0-1 | Check larp's retirement path |
| `dist` profile: fat LTO, 1 CGU, `x86-64-v3` | foxhound | +4.6 % (Windows) | Easy. Haswell supports x86-64-v3 |
| mimalloc behind a switch | Kemerd `VICTORY_HEAP=mi` | not measured | Easy A/B |
| Transparent huge pages `always` | RDNA4 fork | ~50 → ~45 ms; unverified with write watch | One sysctl A/B |

Measured **worse**, do not retry: wider/narrower ask gaps (`ASK_GAP_KB` 512 KiB / 32 MiB vs 8 MiB), `GUARD_HOT`,
`PORT_GUARD`, `COPY_BESIDE`, `ASK_SPREAD`, `ASK_NORESET` (sweep "Not to take").


## Wine itself: what our Wine 11.23 already has, and the fixes other forks made

- **In Wine 11.23 (our system Wine), per `notes/CPU-WINE-REVIEW.md`**: the wineserver view rb-tree
  (`server/mapping.c`, upstream `6a4bd25b`) and **kernel write watch** (MR 7871: `GetWriteWatch` answered by
  `PAGEMAP_SCAN`, not faults; switch `WINE_DISABLE_KERNEL_WRITEWATCH=1` to A/B). makwa's ntdll.so has the
  `PAGEMAP_SCAN` path; kernel has `CONFIG_PTE_MARKER_UFFD_WP`, `/dev/userfaultfd`; `unprivileged_userfaultfd=0`
  (Wine uses user-mode-only uffd; confirm at run time with `WINEDEBUG=+virtual`). THP is `always` already.
  So larp's write-watched memory should already be cheap here; its **guarded physical-page views are not**.
- **Wine fixes of anoyarou/VIctory-RDNA4-linux** (`notes/VIctory-RDNA4-linux.md`), together 441 → 27 ms/frame
  (7900 GRE, 1080p, first scene, docs-only):
  1. `WINE_MAP`: map the title's physical pages with host libc `mmap` (skips wineserver views): 768 ms/s → 13 ms/s.
     **larp lacks it** (larp only cut how many views it remaps: `crates/larp-hle/src/modules/xmem.rs` ~l.733, 902;
     larp's own note: 2,400 mapping changes a frame, "1.9 s a frame under way" in one run).
  2. Pipeline-worker stack-overflow watch (dies silently under Wine).
  3. `LIBRARY_NULL`: vkd3d-proton never kept a pipeline library without it.
  4. `COMPUTE_WAIT_MS`: one-shot compute passes dropped on a cold cache ("people without heads").
  5. Own `rep movsb` memcpy: Wine's ntdll memcpy is a byte loop. (larp: `safecopy.rs` uses `rep movsb` for one path; check others.)
  6. Wine lacks `NtQueryVirtualMemory` class 7 (placeholders): track placeholders in a bitset; Vice-Tay `fcded4eb`
     avoided ~13,700 `VirtualQuery` per frame.
- **32-lane (NVIDIA warp) shader correctness** (Vice-Tay, RDNA4-linux; relevant to the 1080 Ti):
  wave64 `ds_bpermute_b32` scoped to 32-lane halves (upstream `0665a0e8`/#573), paired wave64 for 29 hash-listed
  shadow/water/sky programs (~0.1 ms on a 4090), fused legacy MAD, single-latch canonicalisation for dxil-spirv,
  five wave32 lowering fixes (avatarmanz PRs). Pass 2 checks each against `crates/larp-shader`.
  - Checked (pass 2): larp already has these: `ds_bpermute_b32` per 32-lane half (`emit/lower.rs` ~l.6525),
    paired host waves for hash-listed programs (`emit/by_hash.rs`), one latch per loop for dxil-spirv
    (`emit/bitcode.rs` `unify_latches`), legacy MAD/MAC forms. Nothing to port here.

## Native Linux: kcdev1's design (template for our port)

`kcdev1__victory-linux-native/docs/linux.md`. ELF program, no Wine: own PE mapper (`mmap`), TEB at GS
(`wrgsbase`/`arch_prctl`), guest threads, SEH from signals with its own `.pdata` unwinder, a region table over
`mmap` with `memfd` for physical pages, Win32 surface reimplemented per DLL (`victory-hle/src/linux/`), vkd3d-proton
built as native `.so` (SysV COM; `windows-bindgen` bindings because the `windows` crate does not build on Linux),
presentation through vkd3d-proton's `IDXGIVkSwapChainFactory` + SDL3. Write watching there is `mprotect` guards
+ signal handler (the same fault cost, minus Wine's overhead). Combine with `PAGEMAP_SCAN` for the real gain.

## makwa-specific findings (ours)

- CPU i7-5820K lacks Zen 2's `clzero`, `rdpid`, `clwb`, SSE4a, `monitorx/mwaitx`: larp emulates them per exception
  (`crates/larp-loader/src/console_insn.rs`); the title zeroes memory with `clzero` loops all frame. Under Wine each
  exception is a signal + dispatch. Rewrite at prepare time (larp already rewrites `gs:` accesses there).
- 6 cores vs the console's 8; forks note `THIN_THREADS=14` is wrong for 6-core testers.
- GTX 1080 Ti: no ray query, no mesh shaders, slow FP16; reported vkd3d-proton slowness and an Xid 69 with descriptor
  buffers on Pascal since driver 535. Headless here, so its kernel driver can be swapped (nvdriver: core + CUDA
  verified on 1080 Ti, graphics not started).

## Remaining pass-1 repos

- **SandBar**: title memory in VRAM via resizable BAR + D3D12 GPU upload heaps. Since 2026-12-05 the 5700 XT has an
  8 GB BAR (Above 4G Decoding on), so all VRAM is host-visible under RADV. Porting SandBar's model would mean vkd3d-proton's
  GPU upload heaps; only for data the CPU mostly writes (CPU reads of VRAM over PCIe 3.0 are uncached). The 1080 Ti has no ReBAR.
- **Scarlight** (pablogonz12): Linux/Proton/RADV fork, tested only on RX 9070 XT, Mesa 26.3.1 (our Mesa).
  `docs/hardware.md`: on RDNA1 (gfx1010) 669 of 751 programs compile; the 82 mesh programs need
  `VK_EXT_mesh_shader`, which RADV doesn't expose on RDNA1 (larp falls back, as on Pascal).
  `docs/wave64-on-wave32.md` is a careful study of the same 32-lane questions. Its world speed is 1.6-3.7 fps.
- **Project-VI**: Windows/NVIDIA rewrite; world at 1-5 fps. Nothing to take yet.
- **XSEmu**: a launcher for other runners; its cores were removed on 2026-12-02. Nothing to take.

## Pass 2: candidates checked against larp's code

| Item | larp today | Verdict |
|---|---|---|
| `WINE_MAP` (physical pages via libc `mmap` of the section fd + Wine `MEM_COMMIT`; no wineserver view) | absent. larp's xmem is restructured (`map_joined`/`join`/`lift`/`unmap`, 1,455 lines) vs NV's | **Port**, guided by `victory-linux-nvidia/notes/WINE-MAP-PORT-PLAN.md` (hook table, the four GPU-side checks `is_view`/`readable_view`/`placeholder`/`private_whole` that must learn the "view space", Belobug#478 failure mode: pages taken as foreign → copied whole, 8-10 GB/frame). Off by default, with a start-up probe. Needs the title to verify |
| memcpy byte loop | larp and the title use Microsoft's `vcruntime140` (shipped), not Wine's ntdll memcpy | Likely n/a; confirm ntdll `memcpy` is absent from the first perf profile |
| Placeholder `VirtualQuery` storm | `watch.rs` `is_view` walks `VirtualQuery`; already timed (`vmcalls::Vm::Query`) | Measure in the diag run first |
| 32-lane shader fixes | present (above) | Done |
| Host ray tracing | `LARP_HOST_RT=0` added (`crates/larp-gpu/src/rt.rs`); `run.sh` sets it by default | Done: RT off on both cards |

## GPU decision (2026-12-05)

Develop on the **RX 5700 XT** (native wave64, open RADV, patchable for xmem-style shared addresses, drives the
display) unless the first same-scene A/B shows the 1080 Ti clearly faster or 8 GB too tight. RT off on both.
