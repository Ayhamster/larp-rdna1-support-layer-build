# nvdriver and the GTX 1080 Ti (2026-12-06)

`refs/nvdriver__nvdriver` (github.com/nvdriver/nvdriver, 1,150 commits at 6b68a708) is a clean-room `#![no_std]`
Rust replacement for NVIDIA's **kernel** driver (`nvidia_rs.ko`, RM), run under the stock userspace (libcuda,
the Vulkan/OpenGL ICDs, nvidia-smi). It is not a decomp of the userspace Vulkan driver.

What it says of our card (README table, `docs/PARITY_AND_UNLOCKS.md`):

| | GTX 1080 Ti (GP102) |
|---|---|
| Core driver | verified live: Boost 3.0 1961 MHz, GDDR5X 5505 MHz, PMU fan curve, VPR scrub, PCIe Gen3 retrain |
| CUDA | verified live (#545/#411/#476/#530) |
| 3D (Vulkan/OpenGL) | **blank**: not brought up on Pascal GeForce |
| Display | n/a |

Consequences for larp:

- **Missing features are not the kernel driver's.** Mesh shaders, fragment barycentrics and ray queries are
  exposed (or not) by the userspace ICD, and Pascal has no hardware for the first two (NV/KHR barycentrics need
  Turing). Nothing to patch in at the RM level: larp emulates them (`crate::mesh_emu`, barycentric inputs of
  ours, `docs/research/no-mesh-fallbacks-survey.md`).
- **Running the game on nvidia_rs.ko is not possible yet** (no 3D on Pascal GeForce). Revisit if that column
  fills; until then the stock 580.196.07 module stays.
- **Resizable BAR:** nvdriver enables Resizable BAR1 by default, but that is `pci_resize_resource`, which needs
  the PCIe ReBAR capability; the 1080 Ti has none (BAR1 fixed at 256 MB, checked with lspci on makwa). BAR1 size
  comes from the PCI BAR (`_nv039375rm`, shrunk only by `RMBar1ApertureSizeMB`), so no driver setting makes the
  CPU-visible VRAM window larger. A ReBAR-like effect has to come from where larp puts what the CPU writes
  (heapfeed's copy-queue feed instead of mapped VRAM, upload placement, zero-copy host memory): measure per-frame
  CPU writes and PCIe traffic first.
- **Possible later perf knobs, kernel side, opt-in and risky:** `gddr5x_timing_profile` (runtime GDDR5X timing
  controller for GP102/GP104, per-partition lock checks and rollback) and P0 boost handling. Only usable with
  nvidia_rs.ko loaded, so blocked on the 3D gap above.
