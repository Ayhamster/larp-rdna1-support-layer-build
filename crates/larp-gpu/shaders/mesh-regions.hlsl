cbuffer Info : register(b0) {
    uint usable;
    uint table_word;
    uint zero_count;
    uint pad3;
    uint pad4;
    uint pad5;
    uint pad6;
    uint pad7;
};
StructuredBuffer<uint> args : register(t0);
StructuredBuffer<uint> table : register(t1);
RWStructuredBuffer<uint> out_args : register(u0);
RWStructuredBuffer<uint> output : register(u1);
#ifdef RDNA1
groupshared uint sums[512];
#else
groupshared uint sums[256];
#endif
[numthreads(256, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint n = table[0];
    bool live = i < n;
    uint total = 0;
    uint max_primitives = 0;
    uint gb = 4;
    uint size = 0;
    if (live) {
        uint e = 4 + i * 4;
        uint at = table[e];
        max_primitives = table[e + 1];
        uint cap = min(table[e + 2], 65535u);
        gb = max(table[e + 3], 4u);
        // 1D console dispatches (bymsec/victory-rx580 1dda3e0): y or z of 0 counts as 1.
        uint g = args[at] * max(args[at + 1], 1u) * max(args[at + 2], 1u);
        total = min(g, cap);
        size = min(total * gb + gb, 0x40000000u);
    }
    if (zero_count != 0 && i == 0) {
        output[table_word + 257] = 0;
    }
    sums[i] = size;
    AllMemoryBarrierWithGroupSync();
#ifdef RDNA1
    // Ping-pong the scan between two banks. Each iteration reads only the
    // old bank, so one synchronization is enough. All 256 lanes participate
    // even in a short run. The run length is uniform across the group.
    uint bank = 0;
    [loop]
    for (uint d = 1; d < min(n, 256u); d <<= 1) {
        uint v = i >= d ? sums[bank + i - d] : 0;
        uint sum = min(sums[bank + i] + v, 0x40000000u);
        bank ^= 256;
        sums[bank + i] = sum;
        GroupMemoryBarrierWithGroupSync();
    }
    uint inclusive = sums[bank + i];
#else
    for (uint d = 1; d < 256; d <<= 1) {
        uint v = i >= d ? sums[i - d] : 0;
        GroupMemoryBarrierWithGroupSync();
        sums[i] = min(sums[i] + v, 0x40000000u);
        GroupMemoryBarrierWithGroupSync();
    }
    uint inclusive = sums[i];
#endif
    if (!live) {
        return;
    }
    uint before = inclusive - size;
    uint first = (before + gb - 1) / gb;
    uint start = first * gb;
    uint fit = start < usable ? (usable - start) / gb : 0;
    if (inclusive >= 0x40000000u) {
        fit = 0;
    }
    if (fit < total) {
        total = fit;
        uint was;
        InterlockedAdd(output[table_word + 257], 1u, was);
    }
    output[table_word + 1 + i] = first;
    uint o = i * 16;
    out_args[o] = total;
    out_args[o + 1] = 1;
    out_args[o + 2] = 1;
    out_args[o + 3] = 0;
    out_args[o + 4] = total * max_primitives * 3;
    out_args[o + 5] = 1;
    out_args[o + 6] = 0;
    out_args[o + 7] = 0;
    out_args[o + 8] = total * max_primitives * 3;
    out_args[o + 9] = 1;
    out_args[o + 10] = 0;
    out_args[o + 11] = 0;
    out_args[o + 12] = 0;
}
