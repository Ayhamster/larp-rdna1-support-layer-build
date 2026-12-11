# Route-run analysis scripts

Scripts behind the perf-plan findings of 2026-12-09 (`docs/research/perf-plan.md`, "Start here"). All run on makwa.

Per-spot scripts read `/tmp/holds-<run>/`, written by `holdslice.sh <run>` from the run's log in `bench.db`. A
spots route (`LARP_ROUTE=spots`) logs `spots: holding <spot>` / `hold done`; each hold becomes `<spot>.log`. Check
the run held its spots first: `../trackcheck.py ~/git/larp/work/bench/cap-<run>/track.csv`.

| Script | Needs (build, env) | Says |
|---|---|---|
| `holdslice.sh RUN` | any spots run | slices the log per hold |
| `spotcard.py RUN` | `LARP_CARD_TIMES=1` | card time per spot: busy, mesh, draws, compute, idle, "behind a wait for the copy queue" |
| `copystamps.py RUN` | diagnostics, `LARP_COPY_STAMPS=1` | the graphics queue's stall behind the copy queue, split into copies still running vs done |
| `copybatches.py RUN` | as above (579029b+) | that stall split into before the copy batch began vs while it ran; batch card time |
| `copybatchfit.py RUN CSV` | as above + `LARP_COPY_BATCHES=<csv>` (a4b186d+) | each batch's card time fitted against copies, MB, runs; per-frame totals |
| `copyshape.py RUN` | diagnostics (33f0417+) | copies by place and size; "busy seen from the PC" (not card time: superseded by the stamps) |
| `barprobe.py RUN` | diagnostics, `LARP_FEED_BAR_PROBE=1` | CPU cost of writing the heap feed straight into card memory |
| `rgp_queues.py FILE.rgp` | an RGP trace (`bench.py --rgp-at`) | queue timing without the GUI; read its caution: traced frames distort cross-queue timing |
| `fork_compare.py [RUN ...]` | any (from job 297 on) | the fork comparison: per run, route spots' fps or a timed run's last 480 s (larp or Vesper) |
| `tracy_idle.py BASE THREADS` | a Tracy export (`work/profiles/tracy-run<N>-<spot>`) | CPU zones open during GPU idle |
| `tracy_chain.py BASE SUB FENCE` | as above | per GPU gap: when the submitter and the fence thread woke |
| `tracy_trigger.py BASE` | as above | CPU zones ending just before the GPU resumes |

Example, the copy-queue chain of 2026-12-09 for a new run N with a diagnostics build:

```sh
python3 tools/bench/bench.py enqueue route --gpu amd --profile diag.<build> --env LARP_ROUTE=spots \
  --env LARP_ROUTE_SPOTS='Z:\home\carl\git\larp\work\bench\spots-busy30.txt' --env LARP_ROUTE_SETTLE=4 \
  --env LARP_RT_FALLBACK=1 --env LARP_MESH_HOIST=1 --env LARP_CARD_TIMES=1 --env LARP_CARD_TIMES_TOP=5000 \
  --env LARP_COPY_STAMPS=1 --env LARP_COPY_BATCHES='Z:\home\carl\git\larp\work\bench\copybatches-jobJ.csv'
bash tools/bench/analysis/holdslice.sh N
python3 tools/bench/analysis/copystamps.py N
python3 tools/bench/analysis/copybatchfit.py N ~/git/larp/work/bench/copybatches-jobJ.csv
```

(From zsh, pass the enqueue line through `bash -c`: zsh does not word-split a variable of arguments.)
