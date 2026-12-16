# larp-rdna1-support-layer-build

Experimental Windows x64 support layer for AMD Radeon RX 5000 cards, based on
Imontlaji's RDNA 1 Test3. It uses a no-ray-tracing path with ambient fill,
safer texture clears, and faster warm pipeline checks.

**Development is ongoing. A full start-to-finish playthrough remains
unverified.** Later missions, cutscene transitions, and longer sessions still
need testing.

## Download and install

[Download the Windows x64 support layer](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/download/v1.3.1-rdna1-support-test3-clean/larp-rdna1-support-layer-build-windows-x64-no-save.zip)

1. Extract the ZIP into a new folder.
2. Open `Larp-No-Save` and run **`series-s.cmd`**.
3. At the first prompt, enter the folder containing your own
   `game_scarlett_master.exe`. The launcher remembers the folder.
4. Adjust frame generation under **F10 → Picture**.

The ZIP includes the compiled layer, AMD FidelityFX, D3D12 runtimes
and shader replacements. The first launch may take time to compile
pipelines. Keep the `cache` folder for later starts.

## Reported test results

On the test system, city driving reached around 20–25 FPS with frame generation
off. Prison gameplay reached 30 FPS. Light sources still flickered during the
opening gameplay.

- CPU: AMD Ryzen 5 3600
- GPU: AMD Radeon RX 5700 XT (8 GB)
- RAM: 16 GB DDR4-3200
- Storage: NVMe SSD. An HDD is strongly discouraged.
- OS: Windows 11 26H2. Windows 10 has reported issues. Linux is untested.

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

This project is licensed under [GPL-3.0-or-later](LICENSE).
