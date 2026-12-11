# LARP RDNA 1 Ambient Lighting

An experimental Windows x64 compatibility-layer build for AMD Radeon RX 5000
cards. Based on Imontlaji's RDNA 1 Test3, with an ambient-lighting pass for
deep shadows, safer texture clears, and faster warm pipeline checks.

**Development is ongoing. A complete start-to-finish playthrough remains
unverified.** Testing so far covers selected Chapter 3 gameplay on an RX
5700 XT. Later missions, cutscene transitions, and long sessions still need
testing.
driving in city reaches around 20-25fps with no frame gen. prison gameplay hits 30fps. light sources still flicker in opening gameplay. test build:
CPU: R5 3600
GPU: rx 5700 xt 8gb
RAM: 16gb ddr4 3200mhz
Storage: NVME SSD(HDD highly discouraged)

## Install

1. Start from a working [Imontlaji Test3 installation](https://github.com/Imontlaji/larp/releases/tag/v1.3.1-rdna1-win-test3).
2. Close LARP and extract the [Windows update ZIP](https://github.com/Ayhamster/larp-rdna1-ambient/releases)
   into your existing `Larp` folder. Keep your `data`, `cache`, and `options.ini`.
3. Run **`series-s.cmd`**. It uses the ambient-lighting preset and leaves
   frame generation adjustable in **F10 → Picture**.

The Series S launcher uses FSR Balanced, a 60 FPS default cap, and a 2,650 MB
streaming budget when `options.ini` leaves it at default. The first launch can
refresh the warm pipeline index. The update includes the compiled layer and
launcher for use with your own game files and Test3 runtime.

## Build from source

Use the Rust toolchain pinned in `rust-toolchain.toml` and make DXC available.
From a Windows build environment run `cargo build --locked --release -p larp`.
The Windows launcher sources are in `release/windows-rdna1`.

## Credits and license

- [Imontlaji](https://github.com/Imontlaji/larp/tree/v1.3.1-rdna1-win-test3)
  for the Windows RDNA 1 Test3 base (commit `9b83c4d`).
- [LumeGX-RDNA1](https://github.com/gabztoo/LumeGX-RDNA1/tree/dfe2d841adb0f85d9961e7781dc234a76c276653)
  for the ambient-fill implementation adapted here.
- [LarpCity](https://github.com/larpcity/larp) and
  [VIctory](https://github.com/Marvisak/VIctory) contributors for the
  compatibility layer. The [upstream README](README.upstream.md) and
  [third-party notices](THIRD-PARTY.md) preserve the original credits.

This project is licensed under [GPL-3.0-or-later](LICENSE).
