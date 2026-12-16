StructuredBuffer<uint> args : register(t0);
StructuredBuffer<uint> table : register(t1);
RWStructuredBuffer<uint> out_args : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= table[0]) {
        return;
    }
    uint e = 4 + i * 4;
    uint at = table[e];
    uint max_primitives = table[e + 1];
    uint cap = min(table[e + 2], 65535u);
    // 1D console dispatches (bymsec/victory-rx580 1dda3e0): y or z of 0 counts as 1.
    uint g = args[at] * max(args[at + 1], 1u) * max(args[at + 2], 1u);
    uint total = min(g, cap);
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
