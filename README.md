# RDNA 1 Relight with World Controls

[Download the Windows 11 x64 prerelease](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/download/v1.3.3-rdna1-world/Larp-RDNA1-World-Controls-Win11-x64.zip) · [Previous Relight build](https://github.com/Ayhamster/larp-rdna1-support-layer-build/releases/tag/v1.3.2-rdna1-relight)

This experimental compatibility layer targets Radeon RX 5000 cards without
hardware ray tracing. It uses surface colours to add indirect light and
limits excess blue haze in dark areas. World Controls lets you revisit the
same lighting conditions in free roam.

## Install and play

1. Extract the complete Windows ZIP into a new writable folder on an SSD.
2. Open `Larp-RDNA1-World-Controls` and run **`series-s.cmd`**.
3. Enter the folder containing your own `game_scarlett_master.exe`. The
   launcher remembers this folder. Keep the `cache` directory between runs.
4. Wait for free roam and close the F10 settings menu before pressing **F4**.

The ZIP contains the compatibility software, runtime libraries and shader
replacements. Supply your own game files. Local settings and progress stay
in `data`. Use a separate save slot for testing as the game may save changes
to time and weather.

## World Controls

| Input | Open | Select and adjust | Apply | Close |
| --- | --- | --- | --- | --- |
| Keyboard | F4 | Arrows | Enter | Esc |
| Xbox | LB + RB + right stick click | D-pad | A | B |
| PlayStation | L1 + R1 + R3 | D-pad | Cross | Circle |

Choose a preset or set the hour and minute. Confirm **Clock** to freeze
or resume time while gameplay continues. **Weather** can request sunshine
and release the menu's own hold. The game can take control during a
transition. Resume time and restore automatic weather before starting a mission.

The controls require game build **1.0.2.1**. Set `world_controls = off`
in `rdna1.ini` or use `series-s.cmd -NoWorld` to skip them.
[Controls and troubleshooting](docs/rdna1-relight.md#world-controls)

## Settings and known limits

- The defaults are FSR Balanced and FSR 2x frame generation. Set
  `frame_generation = game` in `rdna1.ini` to use F10 settings, or use
  `series-s.cmd -NoFG` to disable generation for one run.
- The default cap is 60 FPS. Edit `options.ini` while the program is closed
  to change the cap or streaming budget.
- Sunlit shadow edges can look grainy. Demanding scenes may fall below
  20 rendered FPS. Generated frames are counted separately.
- This is a test release for Windows 11 and the RX 5700 XT. The new menu
  has been tested with automated checks, but still needs in-game verification.
- Ctrl+F3 starts a 60-second frame test. After exiting, see the CSV files
  in `logs`. [Reading the reports](docs/rdna1-relight.md#check-a-scene)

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
