RWTexture2D<float4> scene : register(u0);
Texture2D<float4> albedo : register(t0);
Texture2D<float4> bent : register(t1);
RWByteAddressBuffer level : register(u1);
cbuffer C : register(b0) { float factor; uint width; uint height; uint use_bent; };
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height) return;
    // The fill: the factor times the mean light of the surfaces in view
    // ([`AVERAGE`]), as the light a room bounces follows what comes in, times
    // 1 / (1 - their mean colour): a white room bounces it again and again
    // (a white bathroom stayed dark where a green kitchen was right).
    float mean_colour = min(asfloat(level.Load(4)), 0.8);
    float fill = factor * asfloat(level.Load(0)) / (1.0 - mean_colour);
    if (!(fill > 0.0)) return;
    float3 a = albedo[id.xy].rgb;
    float ao = 1.0;
    if (use_bent != 0) {
        float3 cone = bent[id.xy].rgb * 2.0 - 1.0;
        ao = saturate(dot(cone, cone));
    }
    float4 c = scene[id.xy];
    // Into the shadows only: a pixel already as bright as the fill gets
    // less of it, one twice as bright none (the sun's patches, the window,
    // the light the title has stay as it made them).
    float lit = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
    float into = saturate(1.0 - lit / (2.0 * fill));
    c.rgb += a * a * (fill * ao * into);
    scene[id.xy] = c;
}
