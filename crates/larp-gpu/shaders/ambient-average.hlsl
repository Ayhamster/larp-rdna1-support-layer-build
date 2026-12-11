RWTexture2D<float4> scene : register(u0);
Texture2D<float4> albedo : register(t0);
RWByteAddressBuffer level : register(u1);
cbuffer C : register(b0) { float factor; uint width; uint height; uint use_bent; };
groupshared float sums[256];
groupshared float colours[256];
groupshared float counts[256];
[numthreads(16, 16, 1)]
void main(uint3 t : SV_GroupThreadID)
{
    uint i = t.y * 16 + t.x;
    float s = 0.0;
    float r = 0.0;
    float n = 0.0;
    for (uint y = t.y * 8 + 4; y < height; y += 128) {
        for (uint x = t.x * 8 + 4; x < width; x += 128) {
            float3 a = albedo[uint2(x, y)].rgb;
            if (max(a.r, max(a.g, a.b)) < 0.02) continue;
            float lit = dot(scene[uint2(x, y)].rgb, float3(0.2126, 0.7152, 0.0722));
            // Not finite, or a texel the title wrote no light into: out.
            if (!(lit >= 0.0 && lit < 65504.0)) continue;
            s += lit;
            // The colour squared, near enough to linear (as the fill takes it).
            r += dot(a * a, float3(0.2126, 0.7152, 0.0722));
            n += 1.0;
        }
    }
    sums[i] = s;
    colours[i] = r;
    counts[i] = n;
    GroupMemoryBarrierWithGroupSync();
    for (uint k = 128; k > 0; k >>= 1) {
        if (i < k) {
            sums[i] += sums[i + k];
            colours[i] += colours[i + k];
            counts[i] += counts[i + k];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (i == 0) {
        level.Store(0, asuint(counts[0] > 0.0 ? sums[0] / counts[0] : 0.0));
        level.Store(4, asuint(counts[0] > 0.0 ? colours[0] / counts[0] : 0.0));
    }
}
