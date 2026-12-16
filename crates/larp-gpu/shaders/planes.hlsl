Texture2D<float4> plane : register(t0);
SamplerState stretch : register(s0);
cbuffer Params : register(b0) {
    float exposure_mul;
    float paper_white_nits;
    uint flags;
    float shadow_lift;
};
struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};
Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.uv = float2(float(i & 1), float(i >> 1)) * 2.0;
    c.at = float4(c.uv.x * 2.0 - 1.0, 1.0 - c.uv.y * 2.0, 0.0, 1.0);
    return c;
}
float3 pq_to_linear(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / 78.84375);
    float3 num = max(p - 0.8359375, 0.0);
    float3 den = max(18.8515625 - 18.6875 * p, 1e-6);
    return pow(num / den, 1.0 / 0.1593017578125) * 10000.0;
}
float3 linear_to_pq(float3 nits) {
    float3 y = saturate(nits / 10000.0);
    float3 p = pow(y, 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}
// SDR only. Work in display values, in the existing presentation draw.
// Colour guards have soft edges. No history or global exposure changes.
float3 daylight_grade(float3 rgb, float lift) {
    const float3 Y = float3(0.2126, 0.7152, 0.0722);
    float hi = max(rgb.r, max(rgb.g, rgb.b));
    float lo = min(rgb.r, min(rgb.g, rgb.b));
    float y = dot(rgb, Y);
    float spread = hi - lo;

    // Reduce the blue veil on shaded surfaces without flattening bright
    // sky, deep saturated paint or cyan light. Keep their brightness.
    float blue = min(rgb.b - rgb.g, rgb.g - rgb.r);
    float veil = smoothstep(0.015, 0.125, blue)
               * (1.0 - smoothstep(0.43, 0.70, y))
               * (1.0 - smoothstep(0.62 * hi, 0.93 * hi + 0.001, spread));
    // A modest white balance correction for bright sand-coloured light.
    // Neutrals, foliage, saturated colours and shadowed skin stay clear.
    float warm = min(rgb.r - rgb.g, rgb.g - rgb.b);
    float amber = min(max(0.0, warm), 0.115) * smoothstep(0.40, 0.72, y)
                * (1.0 - smoothstep(0.31, 0.55, spread));
    rgb += float3(-0.60, 0.09, 0.88) * amber;

    // Wider toe for shadow detail. Roll bright midtones off gently,
    // leaving a true black and white. Use one multiplier for all channels.
    float toe = saturate(1.0 - hi / 0.73);
    float gain = 1.0 + lift * toe * toe / (hi + 0.032)
               - 0.19 * smoothstep(0.55, 0.92, y) * (1.0 - hi);
    // Moderate saturation where it is already strong. Preserve the
    // luminance of the corrected colour and avoid clipping either end.
    y = dot(rgb, Y);
    hi = max(rgb.r, max(rgb.g, rgb.b));
    lo = min(rgb.r, min(rgb.g, rgb.b));
    float vivid = 0.34 * (1.0 - smoothstep(0.12, 0.63, spread))
                * smoothstep(0.03, 0.25, y) * (1.0 - smoothstep(0.55, 0.87, y));
    vivid = min(vivid, min(lo / max(y - lo, 1e-5),
                           (1.0 - gain * hi) / max(gain * (hi - y), 1e-5)));
    return saturate(gain * (rgb + (lerp(vivid, -0.46, veil)) * (rgb - y)));
}

float4 texel(Corner c) : SV_Target {
    float4 col = plane.Sample(stretch, c.uv);
    // flags & 2: SDR UI plane over HDR10 PQ back buffer
    if ((flags & 2u) != 0u) {
        float3 lin709 = pow(saturate(col.rgb), 2.2);
        float3 lin2020 = float3(
            0.6274039 * lin709.r + 0.3292830 * lin709.g + 0.0433131 * lin709.b,
            0.0690973 * lin709.r + 0.9195404 * lin709.g + 0.0113623 * lin709.b,
            0.0163914 * lin709.r + 0.0880133 * lin709.g + 0.8955953 * lin709.b
        );
        col.rgb = linear_to_pq(lin2020 * paper_white_nits);
        return col;
    }
    if (exposure_mul != 1.0) {
        if ((flags & 1u) != 0u) {
            col.rgb = linear_to_pq(pq_to_linear(col.rgb) * exposure_mul);
        } else {
            float3 lin = pow(max(col.rgb, 0.0), 2.2) * exposure_mul;
            col.rgb = pow(saturate(lin), 1.0 / 2.2);
        }
    }
    if ((flags & 8u) != 0u) {
        col.rgb = daylight_grade(saturate(col.rgb), shadow_lift);
        return col;
    }
    // SDR scene only. Raise the toe of the curve without a pedestal at
    // black or a change to highlights. A common gain keeps hue.
    if (shadow_lift > 0.0) {
        float peak = max(0.0, max(col.r, max(col.g, col.b)));
        float weight = saturate(1.0 - peak / 0.60);
        col.rgb *= 1.0 + shadow_lift * weight * weight / (peak + 0.025);
    }
    // Base SDR only. A shallow S curve restores separation in the
    // mid-tones, with restrained vibrance strongest at low saturation.
    // Both black and white are fixed points. No extra fullscreen pass.
    if ((flags & 4u) != 0u) {
        float3 rgb = saturate(col.rgb);
        float hi = max(rgb.r, max(rgb.g, rgb.b));
        float lo = min(rgb.r, min(rgb.g, rgb.b));
        float luma = dot(rgb, float3(0.2126, 0.7152, 0.0722));
        // Protect the toe. Dark interiors should retain the detail we
        // just recovered rather than being darkened again for contrast.
        float gain = 1.0 + 0.35 * smoothstep(0.15, 0.40, hi) * (1.0 - hi) * (2.0 * hi - 1.0);
        float chroma = 0.10 * (1.0 - hi + lo);
        // Limit by the nearest channel boundary to keep saturated hues.
        chroma = min(chroma, min(lo / max(luma - lo, 1e-5),
                                 (1.0 - gain * hi) / max(gain * (hi - luma), 1e-5)));
        col.rgb = saturate(gain * (rgb + chroma * (rgb - luma)));
    }
    return col;
}
