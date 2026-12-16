//! Independently calculate the emulated mesh argument stream and verify
//! the two GPU implementations against it, including clipped and zero runs.
use super::*;
use crate::rdna1_check::{Gpu, buffer, read, readback, upload};

struct Pair {
    root: ID3D12RootSignature,
    original: ID3D12PipelineState,
    tuned: ID3D12PipelineState,
}

impl Pair {
    fn new(gpu: &Gpu, src: &str, dxil: &[u8]) -> Self {
        let (root, original) = prep(&gpu.device, src, None, None).expect("original mesh preparation");
        assert!(!dxil.is_empty(), "rebuild with DXC for the mesh comparison");
        let tuned = prep_pipeline(&gpu.device, &root, dxil).expect("optimized mesh preparation");
        Self { root, original, tuned }
    }
}

fn words(src: &[u32]) -> Vec<u8> {
    src.iter().flat_map(|n| n.to_le_bytes()).collect()
}

struct Case {
    constants: [u32; 8],
    records: Vec<u32>,
    aux: Vec<u32>,
    groups: u32,
    // Fully initialized output fields, excluding unused words and padding.
    arguments: Vec<[u32; 13]>,
    map: Vec<(usize, u32)>,
}

fn arguments(total: u32, max: u32) -> [u32; 13] {
    let vertices = total * max * 3;
    [total, 1, 1, 0, vertices, 1, 0, 0, vertices, 1, 0, 0, 0]
}

fn map_case(count: Option<u32>, cap: u32) -> Case {
    let mut records = vec![9, 9, 9, 9, 9];
    let xyz = [[0, 2, 0], [71, 0, 0], [301, 2, 1], [1, 7, 9], [65_535, 1, 1]];
    let n = xyz.len() as u32;
    let mut map = Vec::new();
    for (i, [x, y, z]) in xyz.into_iter().enumerate() {
        records.extend([x, y, z, 0xdead, 0xbeef]);
        if (i as u32) < count.unwrap_or(n) {
            let left = cap.min(65_535) - map.len() as u32;
            let groups = (x * y.max(1) * z.max(1)).min(left);
            for k in 0..groups { map.push((map.len(), k)); }
        }
    }
    Case {
        constants: [5, n, 64, cap, u32::from(count.is_some()), 1, 5, 1],
        records, aux: vec![0xdead, count.unwrap_or(0)], groups: 1,
        arguments: vec![arguments(map.len() as u32, 64)], map,
    }
}

fn run_case(n: u32, usable: u32, regions: bool) -> Case {
    let table_word = 64;
    let mut records = vec![0; 3];
    let mut aux = vec![n, 0, 0, 0];
    let mut total_bytes = 0u64;
    let mut clipped = 0;
    let mut output = Vec::new();
    let mut map = Vec::new();
    for i in 0..n {
        let (x, y, z) = ((i * 71 + 11) % 41, i % 3, (i / 2) % 3);
        let (max, cap) = (32 + i % 48, 8 + (i * 17) % 57);
        let bytes = [128, 256, 508, 96, 1024, 3720][i as usize % 6];
        aux.extend([records.len() as u32, max, cap, bytes]);
        records.extend([x, y, z]);
        let mut groups = (x * y.max(1) * z.max(1)).min(cap);
        if regions {
            let first = total_bytes.div_ceil(u64::from(bytes)) as u32;
            map.push(((table_word + 1 + i) as usize, first));
            total_bytes += u64::from((groups + 1) * bytes);
            let fit = usable.saturating_sub(first * bytes) / bytes;
            if fit < groups {
                groups = fit;
                clipped += 1;
            }
        }
        output.push(arguments(groups, max));
    }
    if regions {
        map.push(((table_word + 257) as usize, clipped));
    }
    Case {
        constants: [usable, table_word, 1, 0, 0, 0, 0, 0],
        records, aux, groups: if regions { 1 } else { RUN_SLOTS / 64 },
        arguments: output, map,
    }
}

impl Case {
    fn verify(&self, gpu: &Gpu, pair: &Pair) {
        let device = &gpu.device;
        let input = upload(device, &words(&self.records));
        let aux = upload(device, &words(&self.aux));
        let out = |len| buffer(device, D3D12_HEAP_TYPE_DEFAULT, len, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let size = ARGS_BYTES + SLOT_MAP_BYTES;
        for (label, pso) in [("original", &pair.original), ("optimized", &pair.tuned)] {
            let args = out(ARGS_BYTES);
            let map = out(SLOT_MAP_BYTES);
            let result = readback(device, size);
            let (_alloc, list) = gpu.list();
            // SAFETY: live inputs, one 64-byte slot per output and space for
            // 65536 map entries. The queue is waited before every readback.
            unsafe {
                list.SetComputeRootSignature(&pair.root);
                list.SetPipelineState(pso);
                list.SetComputeRoot32BitConstants(0, 8, self.constants.as_ptr().cast(), 0);
                list.SetComputeRootShaderResourceView(1, input.GetGPUVirtualAddress());
                list.SetComputeRootShaderResourceView(2, aux.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(3, args.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(4, map.GetGPUVirtualAddress());
                list.Dispatch(self.groups, 1, 1);
                let copy = |r| transition(r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
                list.ResourceBarrier(&[copy(&args), copy(&map)]);
                list.CopyBufferRegion(&result, 0, &args, 0, ARGS_BYTES);
                list.CopyBufferRegion(&result, ARGS_BYTES, &map, 0, SLOT_MAP_BYTES);
            }
            gpu.submit(&list);
            let bytes = read(&result);
            let word = |at: usize| u32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().unwrap());
            for (i, expected) in self.arguments.iter().enumerate() {
                let actual: [u32; 13] = std::array::from_fn(|j| word(i * 16 + j));
                assert_eq!(&actual, expected, "{label} arguments at record {i}, {:?}", self.constants);
            }
            for &(i, expected) in &self.map {
                assert_eq!(word(ARGS_BYTES as usize / 4 + i), expected,
                    "{label} map word {i}, {:?}", self.constants);
            }
        }
    }
}

pub(crate) fn check(gpu: &Gpu) {
    let map = Pair::new(gpu, PREP, PREP_DXIL);
    for (limit, cap) in [(None, 0), (Some(0), 4096), (Some(2), 512), (Some(3), 555),
        (Some(10), 1 << 20), (None, 65_535)] {
        map_case(limit, cap).verify(gpu, &map);
    }
    eprintln!("  OK   zero, count-limited, clipped and 65535-group dispatches");
    let run = Pair::new(gpu, RUN, RUN_DXIL);
    run_case(256, 0, false).verify(gpu, &run);
    let regions = Pair::new(gpu, REGIONS, REGIONS_DXIL);
    for n in [1, 2, 3, 7, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256] {
        run_case(n, 64 << 20, true).verify(gpu, &regions);
    }
    run_case(256, 128 << 10, true).verify(gpu, &regions);
    eprintln!("  OK   both versions match CPU draw counts, indexed arguments and clipped regions");
    if std::env::args_os().any(|s| s == "--timings") {
        for (label, pair, case) in [
            ("4096 map entries", &map, map_case(None, 4096)),
            ("8 records", &regions, run_case(8, 64 << 20, true)),
            ("256 records", &regions, run_case(256, 64 << 20, true)),
        ] {
            match dispatch_time(gpu, pair, &case) {
                Some([a, b]) => eprintln!("  {label}, median GPU time per dispatch with barrier, previous {a:.2} us, tuned {b:.2} us"),
                None => {
                    eprintln!("  GPU timestamp measurements unavailable.");
                    break;
                }
            }
        }
    }
}

#[test]
#[ignore = "requires D3D12, D3DCompiler and precompiled DXIL"]
fn gpu_indirect_maps_and_region_table_match_cpu() {
    check(&Gpu::new(false));
}

// Queue timestamps exclude CPU list building, allocation and readback. Both
// shaders run the same work with identical UAV ordering in alternating order.
fn dispatch_time(gpu: &Gpu, pair: &Pair, case: &Case) -> Option<[f64; 2]> {
    const BATCH: u32 = 32;
    const ROUNDS: u32 = 8;
    const STAMPS: u32 = 4 * ROUNDS;
    let device = &gpu.device;
    let mut query: Option<ID3D12QueryHeap> = None;
    // SAFETY: timestamp heap has two slots per timed batch and one readback
    // buffer with one u64 per slot. The command allocator is held until idle.
    unsafe {
        let hz = gpu.queue.GetTimestampFrequency().ok()?;
        if hz == 0 { return None; }
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: STAMPS, NodeMask: 0,
        }, &mut query).ok()?;
        let query = query?;
        let result = readback(device, u64::from(STAMPS) * 8);
        let (_alloc, list) = gpu.list();
        let input = upload(device, &words(&case.records));
        let aux = upload(device, &words(&case.aux));
        let out = |len| buffer(device, D3D12_HEAP_TYPE_DEFAULT, len, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let args = out(ARGS_BYTES);
        let map = out(SLOT_MAP_BYTES);
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
            },
        };
        list.SetComputeRootSignature(&pair.root);
        list.SetComputeRoot32BitConstants(0, 8, case.constants.as_ptr().cast(), 0);
        list.SetComputeRootShaderResourceView(1, input.GetGPUVirtualAddress());
        list.SetComputeRootShaderResourceView(2, aux.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(3, args.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(4, map.GetGPUVirtualAddress());
        for round in 0..ROUNDS {
            for mode in [round % 2, 1 - round % 2] {
                let begin = 4 * round + 2 * mode;
                list.SetPipelineState(if mode == 0 { &pair.original } else { &pair.tuned });
                list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, begin);
                for _ in 0..BATCH {
                    list.Dispatch(case.groups, 1, 1);
                    list.ResourceBarrier(std::slice::from_ref(&barrier));
                }
                list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, begin + 1);
            }
        }
        list.ResolveQueryData(&query, D3D12_QUERY_TYPE_TIMESTAMP, 0, STAMPS, &result, 0);
        gpu.submit(&list);
        let data = read(&result);
        let mut times = [Vec::new(), Vec::new()];
        for (i, stamps) in data.chunks_exact(16).enumerate().skip(2) {
            let a = u64::from_le_bytes(stamps[..8].try_into().ok()?);
            let b = u64::from_le_bytes(stamps[8..].try_into().ok()?);
            let ticks = b.checked_sub(a)?;
            if ticks == 0 { return None; }
            times[i % 2].push(ticks as f64 * 1e6 / hz as f64 / f64::from(BATCH));
        }
        for sample in &mut times { sample.sort_by(f64::total_cmp); }
        Some([times[0][3], times[1][3]])
    }
}
