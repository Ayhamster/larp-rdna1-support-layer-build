# Relight on the RX 5700 XT

Run `series-s.cmd` for FSR Balanced, FSR 2x frame generation, standard mesh
handling and automatic streaming. The launcher shows **Profile world** by
default or **Profile relight** when World Controls is disabled.

## World Controls

Use this menu in offline free roam on build 1.0.2.1. The game continues
running while the panel is open. Give the camera five seconds to settle
after a loading screen or player switch. Close F10 and press F4, or hold
both controller bumpers and click the right stick.

- Move up and down to select a row, then left and right to adjust it.
  Confirm with Enter or the bottom face button. Esc or the right face
  button closes the panel. Simply opening the panel changes nothing.
- The small time is the live reading, when available. The large time is
  the selection. Presets span midnight, dawn, morning, noon, afternoon,
  golden hour, sunset, dusk and night. They use fixed times. For a custom
  time, adjust Hour and Minute and confirm from either row.
- Clock freezes or resumes the day. Weather can request sunshine and
  restore automatic weather. The latter releases the current menu hold.
  A scripted transition can make weather controls unavailable.
- To compare scenes, set Noon and then confirm Freeze on the Clock row.
  Resume time and restore automatic weather before saving or loading.
  The game may autosave world changes. Use a separate save slot.

If the menu never opens, check `logs/play.log` for `World controls enabled`
or a message explaining why the game build or script checks failed.
For a one-run fallback use `series-s.cmd -NoWorld`. To keep this setting,
change `world_controls` to `off` in `rdna1.ini` with the application closed.

## Check a scene

1. Let the area finish loading. Check shaded clothing and furniture near
   bright windows, then turn toward the doorway and back. Look for abrupt
   changes in brightness, coloured lights losing saturation or strong haze.
2. For a timing sample, press **Ctrl+F3**. The test starts after three
   seconds and lasts one minute. Stay on the same route and keep resolution,
   upscaling and frame generation consistent between runs.
3. Close the application normally. `logs/frame-times.csv` contains one row
   per completed test. `FPS` counts rendered frames, `Gen` records frame
   generation, and `P99ms` shows the slowest percentile threshold.
   `Over50ms` counts frames slower than a 20 FPS frame budget.
4. `logs/lighting.csv` records lighting counters on exit even without a
   timing test. Check a screenshot or short clip alongside the counters.
5. `logs/performance.csv` summarises samples with at least 5,000 draws per
   frame. `logs/relight-trace.csv` contains interval counts for the most recent
   session. A zero in Reduced alone cannot establish a haze failure.

## How the lighting works

On AMD without inline ray queries, Relight captures the current surface colour
and optional occlusion when the final gather reads them. The input must be a
live shader read in this command list. An incompatible local barrier rules it
out. The later lighting pass reads a private GPU image in submission order.
Each pixel is consumed once. A frame tag rejects mismatches greater than one
frame. The pass never transitions the original material texture. It adds
neutral diffuse light to dark surfaces using the material's own colour and
soft contact shadows. The light amount is independent of bright windows.
A validated private exposure limit of 2 EV allows the minimum to ramp up
from 0.22 / 64 to 0.22 / 4. Manual or unrecognised exposure ranges are left
alone. The pass does not apply a new screen colour grade.

Relight keeps the local fog workaround. It suppresses the logged volumetric
spotlight only for an eligible single blended colour target without depth
or stencil writes. The two identified diffusion compute programs still run.
When one writes the same FP16 scene as deferred lighting, a private snapshot
lets the renderer reduce up to 76% of new cool light over dark pixels. Existing
colour, neutral haze and highlights are protected. This can also affect
outdoor scenes that use the same effects. There is no reliable room mask.
General weather and particle shaders remain enabled.

## Reading the report

- **Gather**, **Captured**, **Combine** and **Recorded** count renderer commands. **Conflict** means the current read could not be verified. **NoAO** means the pass used its open-surface approximation.
- **LightPoints** counts sampled surface points. **Paired** counts points with a matching material. **Lit** counts points receiving added light above a small threshold. A low Paired fraction indicates a capture or ordering problem.
- **ScatterChecks**, **Matched** and **Filtered** show whether the in-place test could run. **ScatterPoints** and **Reduced** count samples checked and affected. **Haze** also includes overlay bypasses.
- The GPU flags cover 16 by 9 points every 16th frame in the relevant passes. Totals can lag until command lists retire. Blank fields mean no measurement. No pixel colours or personal paths go in this report.
- Full logs are in `logs/play.log` and `logs/play.previous.log`. A session still running may have most of its output in the .err file. Review raw logs for personal paths before sharing.

This is an experimental approximation of indirect light. The synthetic
Direct3D tests cannot confirm the appearance of a particular room or rule
out flicker on the RX 5700 XT.
