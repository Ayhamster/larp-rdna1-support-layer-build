cbuffer Info : register(b0) {
    uint stride_words;
    uint max_records;
    uint max_primitives;
    uint group_cap;
    uint has_count;
    uint build_map;
    uint args_word;
    uint count_word;
};
StructuredBuffer<uint> args : register(t0);
StructuredBuffer<uint> count_buf : register(t1);
RWStructuredBuffer<uint> out_args : register(u0);
RWStructuredBuffer<uint> slot_map : register(u1);
// One group consumes records in order. Lanes write different elements
// of the map. All lanes derive the same capped prefix for each record.
#ifdef RDNA1
#define LANES 64
#else
#define LANES 1
#endif
[numthreads(LANES, 1, 1)]
void main(uint lane : SV_GroupIndex) {
    uint n = has_count != 0 ? min(count_buf[count_word], max_records) : max_records;
    uint cap = min(group_cap, 65535u);
    uint total = 0;
    for (uint r = 0; r < n; ++r) {
        if (total >= cap) {
            break;
        }
        uint at = args_word + r * stride_words;
        uint gx = args[at];
        uint gy = args[at + 1];
        uint gz = args[at + 2];
        // 1D console dispatches (bymsec/victory-rx580 1dda3e0): y or z of 0 counts as 1.
        uint g = gx * max(gy, 1u) * max(gz, 1u);
        uint take = min(g, cap - total);
        if (build_map != 0) {
            for (uint k = lane; k < take; k += LANES) {
                slot_map[total + k] = k;
            }
        }
        total += take;
    }
    if (lane != 0) return;
    out_args[0] = total;
    out_args[1] = 1;
    out_args[2] = 1;
    out_args[3] = 0;
    out_args[4] = total * max_primitives * 3;
    out_args[5] = 1;
    out_args[6] = 0;
    out_args[7] = 0;
    out_args[8] = total * max_primitives * 3;
    out_args[9] = 1;
    out_args[10] = 0;
    out_args[11] = 0;
    out_args[12] = 0;
}
