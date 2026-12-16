// Cell 0 estimates the light in the whole view. The other cells cover
// disjoint screen regions. All read the unmodified lit scene, so the result
// does not depend on the order the GPU schedules the fill groups.
RWTexture2D<float4> scene : register(u0);
Texture2D<float4> albedo : register(t0);
RWByteAddressBuffer level : register(u1);
cbuffer C : register(b0) {
    float factor; uint width; uint height; uint use_bent;
    float minimum_light; uint grid_w; uint grid_h; uint profile; // 0 legacy/local, 1 Daylight, 2 Steady
};
static const float3 Y = float3(0.2126, 0.7152, 0.0722);
groupshared float4 sums[256];
groupshared float counts[256];

void accumulate(uint2 xy, inout float4 total, inout float n) {
    float3 a = albedo[xy].rgb;
    if (max(a.r, max(a.g, a.b)) < 0.02) return;
    float3 c = scene[xy].rgb;
    float lum = dot(c, Y);
    if (!(lum >= 0.0 && lum < 65504.0)) return;
    if (grid_w == 0) {
        // The previous profile uses the arithmetic mean of luminance.
        // For Steady, one extreme sample cannot change the whole frame.
        c = profile == 2 ? (lum / (1.0 + lum)).xxx : lum.xxx;
    } else {
        // A bright bulb crossing a sample should not flash an entire room.
        // Compress the sample's peak only for the bounce estimate.
        c = max(c, 0.0);
        c /= 1.0 + 0.50 * max(c.x, max(c.y, c.z));
    }
    total += float4(c, dot(a * a, Y));
    n += 1.0;
}

[numthreads(16, 16, 1)]
void main(uint3 t : SV_GroupThreadID, uint3 group : SV_GroupID)
{
    uint i = t.y * 16 + t.x;
    float4 total = 0.0;
    float n = 0.0;
    if (group.x == 0 && profile == 1) {
        // Don't leave one group scanning an entire 4K view after all
        // the local groups have finished. Use 64 x 32 stratified samples
        // with a fixed phase so a still camera never shimmers.
        [unroll] for (uint j = 0; j < 8; ++j) {
            uint2 p = t.xy + uint2(j % 4, j / 4) * 16;
            accumulate((2 * p + 1) * uint2(width, height) / uint2(128, 64), total, n);
        }
    } else if (group.x == 0) {
        for (uint y = t.y * 8 + 4; y < height; y += 128)
            for (uint x = t.x * 8 + 4; x < width; x += 128)
                accumulate(uint2(x, y), total, n);
    } else {
        uint cell = group.x - 1;
        uint2 tile = uint2(cell % grid_w, cell / grid_w);
        uint2 xy = (tile * 32 + 2 * t.xy + 1) * uint2(width, height) / (32 * uint2(grid_w, grid_h));
        accumulate(xy, total, n);
    }
    sums[i] = total;
    counts[i] = n;
    GroupMemoryBarrierWithGroupSync();
    for (uint k = 128; k > 0; k >>= 1) {
        if (i < k) {
            sums[i] += sums[i + k];
            counts[i] += counts[i + k];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (i == 0) {
        float4 avg = sums[0] / max(counts[0], 1.0);
        if (grid_w != 0) {
            // Precompute the energy and tint once per cell. Light surfaces
            // reflect more, but a close white wall cannot amplify it 5x.
            float3 energy = avg.rgb * (factor / max(1.0 - avg.a, 0.40));
            float lum = dot(energy, Y);
            avg.rgb = lerp(lum.xxx, energy, profile == 1 ? 0.14 : 0.25);
            // A tile with only sky or a sliver of geometry is unreliable.
            avg.a = saturate(counts[0] / 64.0);
        }
        level.Store4(group.x * 16, asuint(avg));
    }
}
