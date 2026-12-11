# Mesa patches for makwa (RX 5700 XT, RDNA1 / GFX10.1)

Private, local builds only; never sent upstream (Mesa's own policy for AI-written changes applies to them).

`mesa-26.3.1-larp-rdna1-barycentrics.patch`, on tag `mesa-26.3.1`:
- RADV advertises `VK_KHR_fragment_shader_barycentric` on GFX10 too. Upstream gates it on GFX10.3 because
  GFX10 cannot tell which vertex is provoking, so it cannot put the weights in the spec's order.
- On GFX10 the weights are the hardware's own (1-i-j, i, j) with P0 the provoking vertex, and per-vertex
  ("strict") inputs read the parameter cache without `ROTATE_PC_PTR` (a GFX10.3 field). That is the order
  larp's translator assumes (it lowers the console's `v_interp_*` with P0 as vertex 0).
- Effect (runs 4 vs 5): 1,252 refused graphics pipelines -> 0; draws per frame ~450 -> ~810.

Build (tools-src/mesa-26.3.1, RADV only, Haswell-tuned):
    meson setup build-larp --prefix=$PWD/../mesa-larp --buildtype=release -Db_ndebug=true \
      -Dc_args='-march=haswell -mtune=haswell' -Dcpp_args='-march=haswell -mtune=haswell' \
      -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=x11,wayland -Dllvm=disabled -Dvideo-codecs= \
      -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dopengl=false -Dgles1=disabled -Dgles2=disabled \
      -Dvulkan-layers= -Dtools= -Dbuild-tests=false
    ninja -C build-larp install
run.sh uses it for --gpu amd (VK_DRIVER_FILES); LARP_SYSTEM_MESA=1 for the system's.

## mesa-26.3.1-larp-rdna1-mesh.patch (experimental, 2026-12-08)

VK_EXT_mesh_shader (mesh only, no task) on GFX10 / RDNA1 (RX 5700 XT).

**Building and selecting it**

- Built into a separate prefix, `tools-src/mesa-larp-mesh`.
  - Build dir: `build-larp-mesh`, with the same options as `build-larp`.
- Selected with `LARP_MESA_ICD=$LARP_TOOLS/mesa-larp-mesh/share/vulkan/icd.d/radeon_icd.x86_64.json`.
- Needs the vkd3d-proton fork's `larp-rdna1-mesh` branch, through `VKD3D_DIR`.
  - The installed build is `vkd3d-proton-3.2-larpmesh`.
  - It gives mesh tier 1 without amplification shaders.

**Shared source tree.** The source tree is shared with `build-larp`, so rebuilding `mesa-larp` from it turns RDNA1 mesh on there too. To avoid that, do one of these:

- run with `RADV_LARP_MESH=0` for the old behaviour;
- reverse this patch before rebuilding `mesa-larp`.

**What the patch changes**

- `radv_physical_device.c`:
  - Adds `radv_mesh_enabled()`: on with GFX10 + NGG + ACO. `RADV_LARP_MESH=0` turns it off.
  - Task shaders stay GFX10.3+.
- `radv_cmd_buffer.c`:
  - GS fast launch is off for mesh on GFX10, because it hangs the GPU. The BC-250 (GFX1013) project found the same. `RADV_LARP_MESH_FAST_LAUNCH=1` restores it.
  - Indirect mesh draws use `DRAW_INDIRECT_MULTI`, because `DISPATCH_MESH_INDIRECT_MULTI` doesn't exist before GFX10.3. 1D dispatches only.
- `radv_shader_args.c`: the mesh workgroup index is read from the GS primitive ID VGPR.
  - Each workgroup is one input point of the auto-index draw.
  - Without fast launch, no ES stage gives a vertex ID.
- `ac_nir_lower_ngg_mesh.c`: the GFX10 fully-culled workaround now covers mesh too. On GFX10, a subgroup with no primitives hangs.

**vkd3d-proton mesh tests on the 5700 XT**

| Test | Result |
|---|---|
| `create_pipeline` | 11/11 |
| `execute_indirect` | 163/163 |
| `execute_indirect_state` | 30/30 |
| `rendering` | hangs at its culling case; not yet understood |

The culling case combines:

- dynamic primitive counts;
- per-primitive data;
- `SV_GroupID` over 4 groups.
