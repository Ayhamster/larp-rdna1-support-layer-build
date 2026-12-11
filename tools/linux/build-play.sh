#!/usr/bin/env bash
# A build to play, nothing else in it: release code generation with whole-program optimisation for this PC's
# processor (makwa's i7-5820K: target-cpu=haswell), no debug information or symbols, and logging compiled out
# (tracing's `release_max_level_off`: no log lines are made at all). No `diagnostics`, no Tracy. The F10 menu and
# the Shift+F9 frame counter are part of the plain build and stay.
#   tools/linux/build-play.sh        then: ./play.sh --build play   (from ~/git/larp)
# Output: work/bin-play/larp.exe, in its own target folder (target-play) so the other builds keep theirs.
set -euo pipefail
. "$(dirname "$0")/env.sh"
[ -x "$DXC" ] || { echo "no dxc at $DXC" >&2; exit 1; }
cd "$LARP_SRC"
export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/.cache/cargo-xwin}"
export CARGO_TARGET_DIR="$LARP_SRC/target-play"
export CARGO_PROFILE_RELEASE_DEBUG=false CARGO_PROFILE_RELEASE_STRIP=symbols
export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export RUSTFLAGS="-C target-cpu=haswell" CFLAGS="-march=haswell" CXXFLAGS="-march=haswell"
cargo xwin build --target x86_64-pc-windows-msvc -p larp --release --features tracing/release_max_level_off

bin="$LARP_WORK/bin-play"
mkdir -p "$bin"
cp -f "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/larp.exe" "$bin/"
rm -f "$bin/larp.pdb"
for f in msvcp140.dll vcruntime140.dll vcruntime140_1.dll SDL3.dll D3D12 dlss fsr; do
    [ -e "$bin/$f" ] || ln -s "$LARP_RELEASE/bin/$f" "$bin/$f"
done
# The replacement shaders this build compiled (build.rs writes them to target/shader-replace): a copy, so a
# later build of another version does not change them under this one.
rm -rf "$bin/shader-replace"; cp -a "$LARP_SRC/target/shader-replace" "$bin/shader-replace"
echo "play build: $(git -C "$LARP_SRC" describe --always --dirty), no debug info, no logging, fat LTO, haswell" > "$bin/BUILD.txt"
echo "staged $bin"
