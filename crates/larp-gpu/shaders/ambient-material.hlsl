// Only FinalGather reads the title's G-buffer here. The deferred consumer
// reads a private one-use copy, never a texture the title has since reused.
Texture2D<float4> colour : register(t0);
Texture2D<float4> cones : register(t1);
RWTexture2D<float4> scene : register(u0);
RWTexture2D<uint> work : register(u1);
cbuffer C : register(b0) {
    uint width, height, operation, tag;
    float minimum_light;
    uint have_cones;
};

void gather(uint2 p) {
    uint3 a = uint3(saturate(colour[p].rgb) * 255.0 + 0.5);
    float ao = 0.90;
    if (have_cones) {
        float3 n = cones[p].rgb * 2.0 - 1.0;
        float open = saturate(dot(n, n));
        // Preserve contact shadows, with a gentler response on surfaces
        // that receive light from only one side of the hemisphere.
        ao = smoothstep(0.0, 0.10, open) * (0.60 + 0.40 * sqrt(open));
    }
    work[p] = a.r | (a.g << 8) | (a.b << 16) | ((uint)(ao * 255.0 + 0.5) << 24);
    work[p + uint2(width, 0)] = tag;
}

uint illuminate(uint2 p) {
    uint2 stamp = p + uint2(width, 0);
    uint captured = work[stamp];
    // Consume once, even for black or fully lit surfaces. Lists recorded
    // on opposite sides of Present can be one display tick apart.
    work[stamp] = 0;
    if (!captured || (max(captured, tag) - min(captured, tag) > 1)) return 0;
    uint mat = work[p];
    float ao = (float)(mat >> 24) / 255.0;
    float3 a = float3(mat & 255u, (mat >> 8) & 255u, (mat >> 16) & 255u) / 255.0;
    float4 c = scene[p];
    float peak = max(c.r, max(c.g, c.b));
    if (!all(c.rgb >= 0.0) || !(peak < 2.0 * minimum_light)) return 1;
    // Fixed, neutral irradiance. No frame average, global tint or
    // dependence on the number of bright window pixels in view.
    float shadow = 1.0 - smoothstep(0.0, 2.0 * minimum_light, peak);
    float3 extra = a * a * (minimum_light * ao * shadow);
    c.rgb += extra;
    scene[p] = c;
    return any(extra > 0.00001) ? 3 : 1;
}

// Bracket only a known in-place scattering dispatch. FP16 input stored
// exactly, including values too bright to fit an 8-bit presentation image.
void before_scattering(uint2 p) {
    float3 rgb = scene[p].rgb;
    work[p] = f32tof16(rgb.r) | (f32tof16(rgb.g) << 16);
    work[p + uint2(width, 0)] = f32tof16(rgb.b);
}

uint after_scattering(uint2 p) {
    uint rg = work[p];
    float3 old = float3(f16tof32(rg & 65535u), f16tof32(rg >> 16),
                        f16tof32(work[p + uint2(width, 0)]));
    float4 now = scene[p];
    if (!all(old >= 0.0) || !all(now.rgb >= 0.0) || !all(now.rgb <= 65504.0)) return 0;
    float3 added = max(0.0, now.rgb - old);
    // Change only the positive difference this dispatch added over
    // shadows. Keep neutral haze, warm light and existing blue objects.
    float excess = added.b - max(added.r, added.g * 0.95);
    float strength = smoothstep(0.10, 0.40, excess / max(added.b, 0.0001));
    float shadow = 1.0 - smoothstep(0.025, 0.14, max(old.r, max(old.g, old.b)));
    float highlight = 1.0 - smoothstep(0.20, 0.70, max(now.r, max(now.g, now.b)));
    float reduction = 0.76 * strength * shadow * highlight;
    if (reduction > 0.0) {
        now.rgb -= added * reduction;
        scene[p] = now;
        return any(added * reduction > 0.00001) ? 2 : 0;
    }
    return 0;
}

// On sampled frames report flags, never scene values. One thread per
// cell owns a dedicated word outside both full-resolution planes.
void report_status(uint2 p, uint flags) {
    if ((tag & 15u) || width < 16 || height < 9) return;
    uint2 grid = uint2(16, 9);
    uint2 size = uint2(width, height);
    uint2 cell = p * grid / size;
    if (all(p == (2 * cell + 1) * size / (2 * grid))) {
        work[uint2(width * 2, 0) + cell] = (tag << 2) | flags;
    }
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint2 p = id.xy;
    if (p.x >= width || p.y >= height) return;
    if (operation == 0) gather(p);
    else if (operation == 1) report_status(p, illuminate(p));
    else if (operation == 2) before_scattering(p);
    else if (operation == 3) report_status(p, after_scattering(p));
}
