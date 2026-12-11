# larp-rdna1-support-layer-build

Experimental Windows x64 support layer for AMD Radeon RX 5000 cards, based on
Imontlaji's RDNA 1 Test3. It uses a no-ray-tracing path with ambient fill,
safer texture clears, and faster warm pipeline checks.

**Development is ongoing. A full start-to-finish playthrough remains
unverified.** Later missions, cutscene transitions, and longer sessions still
need testing.

## Download and install

**Try the Chapter 3 build first.** It starts from a save after Full House so you
can test frame rate, rendering, and stability in the open world on your PC
before starting a playthrough.

- [Download the compiled Windows ZIP with the Chapter 3 save](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/download/v1.3.1-rdna1-support-test3-chapter3-r2/larp-rdna1-support-layer-build-windows-x64-chapter-3.zip)
- [Download the compiled Windows ZIP for a fresh start](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/download/v1.3.1-rdna1-support-test3-no-save-r2/larp-rdna1-support-layer-build-windows-x64-no-save.zip)

1. Extract the chosen ZIP into a new folder.
2. Open `Larp-Chapter-3` or `Larp-No-Save` and run **`series-s.cmd`**.
3. At the first prompt, enter the folder containing your own
   `game_scarlett_master.exe`. The launcher saves this path for later runs.
4. In the Chapter 3 build, use **Continue** or the **Load** menu to open the
   included save. Frame generation is available in **F10 → Picture**.

Both ZIPs include the compiled layer, the AMD FidelityFX and D3D12 runtimes,
and the shader replacements. They use your own game files. The first start
may spend time compiling pipelines. Keep the `cache` folder for later starts.

## Reported test results

On the test system, city driving reached around 20–25 FPS with frame generation
off. Prison gameplay reached 30 FPS. Light sources still flickered during the
opening gameplay.

- CPU: AMD Ryzen 5 3600
- GPU: AMD Radeon RX 5700 XT (8 GB)
- RAM: 16 GB DDR4-3200
- Storage: NVMe SSD. An HDD is strongly discouraged.
- OS: Windowss 11 26H2 (windows 10 doesnt seem to work yet linux is untested)

## Build from source

Use the Rust toolchain pinned in `rust-toolchain.toml` and make DXC available.
On Windows, run `cargo build --locked --release -p larp`. The launcher
sources are in `release/windows-rdna1`.

## Contributors and credits

- **Codex (OpenAI)** contributed the renderer changes, Windows launchers,
  release packaging, and verification.
- [Imontlaji](https://github.com/Imontlaji/larp/tree/v1.3.1-rdna1-win-test3)
  provided the Windows RDNA 1 Test3 base at commit `9b83c4d`.
- [LumeGX-RDNA1](https://github.com/gabztoo/LumeGX-RDNA1/tree/dfe2d841adb0f85d9961e7781dc234a76c276653)
  provided the ambient-fill implementation adapted here.
- [LarpCity](https://github.com/larpcity/larp) and
  [VIctory](https://github.com/Marvisak/VIctory) provided the underlying
  compatibility layer. The [upstream README](README.upstream.md) and
  [third-party notices](THIRD-PARTY.md) preserve the original credits.
- **WEBCHIK** created the [Chapter 3 test save](https://vgtimes.com/games/gta-6/files/101373-chapter-3-after-the-full-house-mission-xbox-victory.html),
  shared on VGTimes by **STR1KE**.

This project is licensed under [GPL-3.0-or-later](LICENSE).
