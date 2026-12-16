RWTexture2D<float4> scene : register(u0);
Texture2D<float4> albedo : register(t0);
Texture2D<float4> bent : register(t1);
RWByteAddressBuffer level : register(u1);
cbuffer C : register(b0) {
    float factor; uint width; uint height; uint use_bent;
    float minimum_light; uint grid_w; uint grid_h; uint profile; // 0 legacy/local, 1 Daylight, 2 Steady
};
static const float3 Y = float3(0.2126, 0.7152, 0.0722);

float3 cell_light(uint index, float3 global_light) {
    float4 sample_light = asfloat(level.Load4((index + 1) * 16));
    return lerp(global_light, sample_light.rgb, 0.55 * sample_light.a);
}

float3 bounce(float2 center) {
    float4 avg = asfloat(level.Load4(0));
    if (profile == 2) {
        // A neutral material floor carries an unlit room. Bound the
        // influence of a moving window or lamp, and never borrow its hue.
        float extra = max(0.0, factor * avg.r / max(1.0 - avg.a, 0.5));
        float fill = minimum_light * (1.0 + extra / (minimum_light + extra));
        return fill.xxx;
    }
    if (grid_w == 0) {
        float previous = factor * avg.r / (1.0 - min(avg.a, 0.8));
        return previous.xxx;
    }
    uint2 grid = uint2(grid_w, grid_h);
    float2 pos = clamp(center * float2(grid) / float2(width, height) - 0.5, 0.0, float2(grid - 1));
    uint2 lo = uint2(pos);
    uint2 hi = min(lo + 1, grid - 1);
    float2 f = frac(pos);
    float3 top = lerp(cell_light(lo.y * grid_w + lo.x, avg.rgb), cell_light(lo.y * grid_w + hi.x, avg.rgb), f.x);
    float3 bot = lerp(cell_light(hi.y * grid_w + lo.x, avg.rgb), cell_light(hi.y * grid_w + hi.x, avg.rgb), f.x);
    float3 light = lerp(top, bot, f.y);
    // Use a neutral minimum for unlit material, before exposure. This
    // vanishes in daylight and never becomes a grey pedestal on black.
    return light + max(0.0, minimum_light - dot(light, Y));
}

void add_light(uint2 xy, float3 light, float fill)
{
    if (xy.x >= width || xy.y >= height) return;
    float4 c = scene[xy];
    float lit = dot(c.rgb, Y);
    if (!(lit >= 0.0 && lit < 2.0 * fill)) return;
    float3 a = albedo[xy].rgb;
    // A missing occlusion surface should approximate an open wall.
    float ao = profile == 2 ? 0.90 : 1.0;
    if (use_bent != 0) {
        float3 cone = bent[xy].rgb * 2.0 - 1.0;
        ao = saturate(dot(cone, cone));
        // The old local profile attenuated a half-length bent cone
        // to just 20%. Preserve creases but open softly occluded areas.
        if (profile == 2) ao = smoothstep(0.0, 0.12, ao) * (0.65 + 0.35 * sqrt(ao));
        else if (profile == 1) ao = lerp(ao, sqrt(ao), 0.65);
        else if (grid_w != 0) ao *= 0.72 + 0.28 * ao;
    }
    float into = 1.0 - lit / (2.0 * fill);
    c.rgb += a * a * light * (ao * into);
    scene[xy] = c;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    // Only the slowly varying irradiance estimate is shared by a 2x2
    // quad. All scene, albedo and occlusion reads stay at full resolution.
    uint2 xy = profile == 1 ? id.xy * 2 : id.xy;
    if (xy.x >= width || xy.y >= height) return;
    float3 light = bounce(float2(xy) + (profile == 1 ? 1.0 : 0.5));
    float fill = dot(light, Y);
    if (!(fill > 0.0)) return;
    add_light(xy, light, fill);
    if (profile == 1) {
        add_light(xy + uint2(1, 0), light, fill);
        add_light(xy + uint2(0, 1), light, fill);
        add_light(xy + uint2(1, 1), light, fill);
    }
}
