# What the RX 5700 XT (RDNA1) lacks for GTA VI, and how larp covers it

Measured with the bench (tools/bench), in game (beacon phase in_game), 2026-12-06.

| Console feature | RADV on Navi10 | Effect in game | Fix |
|---|---|---|---|
| Fragment barycentrics / per-vertex PS inputs | not advertised (GFX10.3+) | 1,252 graphics pipelines refused, ~400 draws/frame dropped: models missing | **Done**: patched RADV (patches/mesa) |
| Mesh shaders | not advertised (GFX10.3+: per-primitive param exports are GFX10.3 hardware) | 78 mesh pipelines refused, ~220-260 draws/frame dropped | **Next**: mesh-as-compute in larp (below) |
| Ray queries | not exposed (no RT hardware); larp's host RT off | 64 compute pipelines refused, ~2 dispatches/frame dropped | Make the title take its no-RT path (decomp) |
| 16-bit wave sum with inactive lanes | translator gap | 2 compute shaders | translator |

The 1080 Ti (Pascal) lacks barycentrics and mesh shaders too, so the mesh fallback serves both cards; Pascal's
barycentrics need the translator-side fallback (Leonida's `--bary-fallback` design) since NVIDIA's driver can't be patched.

## Mesh shaders as compute (design, after avivetech/Leonida docs/design.md "Mesh shaders as compute")

The console's mesh program (NGG, wave64, 128 threads, max 128 vertices/128 primitives in the corpus) is
translated a second time as `cs_6_6` with the same body; only the outputs change:
- each group writes a slot of a UAV at `group * slot_bytes`: header (vertex count, primitive count), then
  max_vertices vertex records (position + each output row as a vec4), then max_primitives primitive records
  (3 indices + culled flag, then each per-primitive row);
- the draw path replaces `DispatchMesh(x)` with `Dispatch(x)` of that compute pipeline into a per-list
  scratch ring, a UAV barrier, then `DrawInstanced(x * max_primitives * 3)` with a generated vertex shader
  that pulls corner `vid % 3` of primitive `vid / 3` from the slot (culled or past the count -> NaN position)
  and emits the per-primitive rows as nointerpolation outputs; the pixel shader is translated with those rows
  as ordinary flat inputs instead of PSG1 per-primitive inputs.
Cost to watch: render-pass breaks around each compute dispatch; batch the dispatches of consecutive mesh draws.
