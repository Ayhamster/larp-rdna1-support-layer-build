#!/usr/bin/env bash
# Cross-builds larp.exe (x86_64-pc-windows-msvc) with cargo-xwin and stages a runnable folder.
#   tools/linux/build.sh [release|diag|diag-hsw|tracy|dev] [extra cargo args...]
#     release  plain release (what the package ships)
#     diag     release + `diagnostics` (debug logs, capture switches, stack dumps)
#     tracy    release + `tracy` (Tracy client on 127.0.0.1:8086)
#     dev      unoptimised debug build
# Output: work/bin-<profile>/larp.exe (+ .pdb), the runtime DLLs from release/bin, and shader-replace/.
set -euo pipefail
. "$(dirname "$0")/env.sh"
profile="${1:-release}"; shift || true
case "$profile" in
    release) args=(--release);                                    dir=release ;;
    diag)    args=(--profile diag --features diagnostics);         dir=diag ;;
    diag-hsw) args=(--profile diag-hsw --features diagnostics);    dir=diag-hsw
             # makwa only (i7-5820K, Haswell-E): AVX2/FMA/BMI2 code; its own target folder.
             export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-cpu=haswell" CFLAGS="${CFLAGS:+$CFLAGS }-march=haswell"
             export CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }-march=haswell" CARGO_TARGET_DIR="$LARP_SRC/target-hsw" ;;
    tracy)   args=(--profile tracy --features tracy);              dir=tracy ;;
    dev)     args=();                                              dir=debug ;;
    *) echo "unknown profile $profile" >&2; exit 1 ;;
esac
[ -x "$DXC" ] || { echo "no dxc at $DXC" >&2; exit 1; }
cd "$LARP_SRC"
# xwin's MSVC CRT + Windows SDK cache (downloaded once; Microsoft's licence accepted by cargo-xwin).
export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/.cache/cargo-xwin}"
cargo xwin build --target x86_64-pc-windows-msvc -p larp "${args[@]}" "$@"

out="${CARGO_TARGET_DIR:-$LARP_SRC/target}/x86_64-pc-windows-msvc/$dir"
bin="$LARP_WORK/bin-$profile"
mkdir -p "$bin"
cp -f "$out/larp.exe" "$bin/"
[ -f "$out/larp.pdb" ] && cp -f "$out/larp.pdb" "$bin/"
# Runtime files from the shipped package (not built here): CRT, SDL3, Agility SDK, DLSS, FSR.
for f in msvcp140.dll vcruntime140.dll vcruntime140_1.dll SDL3.dll D3D12 dlss fsr; do
    [ -e "$bin/$f" ] || ln -s "$LARP_RELEASE/bin/$f" "$bin/$f"
done
# Replacement shaders build.rs compiled.
rm -rf "$bin/shader-replace"; ln -s "$LARP_SRC/target/shader-replace" "$bin/shader-replace"
git -C "$LARP_SRC" describe --always --dirty > "$bin/BUILD.txt" 2>/dev/null || true
echo "staged $bin"
