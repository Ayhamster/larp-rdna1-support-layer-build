# RDNA 1 Relight for Windows 11

[Download Relight for Windows x64](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/download/v1.3.2-rdna1-relight/Larp-RDNA1-Relight-Win11-x64.zip)

This experimental compatibility layer targets AMD Radeon RX 5000 cards
without hardware ray tracing. The single Series S launcher uses Relight by
default. It adds indirect light using surface colours and limits excess
blue haze in dark areas.

## Install and play

1. Extract the entire Windows ZIP into a new, writable folder on an SSD.
2. Open `Larp-RDNA1-Relight` and double-click **`series-s.cmd`**.
3. When prompted, enter the folder containing your own
   `game_scarlett_master.exe`. The launcher remembers the folder.
4. Allow time for the first pipeline compilation. Keep the `cache` folder
   between launches. Your settings and progress stay in `data`.

The ZIP contains the compatibility layer, runtime libraries and shader
replacements. You supply your own game files. Use a fresh folder to keep
older launchers and settings separate.

## Settings and known limits

- Start with FSR Balanced. Set `upscaler_scale` in `rdna1.ini` to
  `quality` or `performance` if needed. Adjust frame generation in
  **F10 → Picture**.
- The default cap is 60 FPS. Change the cap or automatic streaming budget
  in `options.ini` with the application closed.
- Some sunlit walls still show grainy shadow edges. Demanding scenes can
  fall below 20 rendered FPS. Generated frames are counted separately.
  A full playthrough and long sessions remain unverified.
- Press **Ctrl+F3** for a 60-second frame test. After exiting, see
  `logs/frame-times.csv` and `logs/lighting.csv`.
  [How to read the reports](docs/rdna1-relight.md)

The reference PC runs Windows 11 26H2 with an RX 5700 XT (8 GB),
a Ryzen 5 3600, 16 GB DDR4-3200 and an NVMe SSD. Windows 10 has reported
issues. Linux is untested for this build.

## Build from source

Use the Rust toolchain pinned in `rust-toolchain.toml` and put DXC on PATH.
On Windows run `cargo build --locked --release -p larp`. Launcher sources
are in `release/windows-rdna1`. The Windows ZIP includes the runtime files
needed alongside `bin/larp.exe`.

## Contributors and credits

- **Codex (OpenAI)** contributed the renderer changes, Windows launcher,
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
