//! Mesh shaders on hosts without them (the GTX 1080 Ti; RDNA1, where RADV's mesh path hangs
//! the card), after yoraudev/VIctory 9bfe067 (carried by kalinizer/victory-polaris). A mesh
//! pipeline is drawn in two steps through one buffer on the card:
//! 1. its mesh program, lowered to compute (`larp_shader::emit::translate_mesh_emulated`),
//!    writes each group's primitives' index words, vertices and per-primitive values to the
//!    group's slice of [`Buffers::output`] (`u0` in `MESH_EMU_SPACE`);
//! 2. the generated unpack vertex program (`larp_shader::emit::unpack_vertex_shader`) reads it
//!    back (`t0`) by `SV_VertexID`, three vertices a primitive slot, a culled one at a NaN
//!    position, for the title's pixel program.
//!
//! A direct dispatch runs in chunks of at most [`Buffers::group_cap`] groups, the chunk's first
//! group passed as `b0`. An indirect one first runs [`PREP`], which sums the records' group
//! counts (clamped to the cap), writes the host dispatch and draw arguments, and with several
//! records the slot map (`t0`: each host group's group within its record), `b0` then holding
//! `larp_shader::emit::INDIRECT_SLOT_MAP_FLAG`.
//!
//! A run of single-record indirect dispatches with no count on one list shares one prep
//! ([`RUN`], [`Run`]): each takes a slot of the arguments. With regions ([`REGIONS`],
//! `LARP_MESH_REGIONS`, not in the vertex mode) the prep also gives each its own part of the
//! output, end to end, so a dispatch's compute step does not wait for the draw before it: in a
//! run the output is only moved to readable before each draw (the compute step of the next
//! writes its own part while the draws before still read theirs), and back to common at the
//! run's end.
//!
//! Each step moves the buffers between the common state and the one it needs, so lists
//! recorded apart and submitted together find them as they expect.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host, transition};
use crate::hostmem::Pool;

/// Words of the slot map: one per host group (the cap is 65,535 groups).
const SLOT_MAP_BYTES: u64 = 65_536 * 4;
/// Single-record indirect dispatches one run's prep ([`RUN`]) makes arguments for at most.
pub(crate) const RUN_SLOTS: u32 = 256;
/// Bytes of one dispatch's arguments: the host dispatch's at byte 0, the draw's at
/// [`DRAW_ARGS_AT`], the indexed draw's at [`DRAW_INDEXED_ARGS_AT`]. [`PREP`] fills slot 0.
pub(crate) const SLOT_BYTES: u64 = 64;
const ARGS_BYTES: u64 = RUN_SLOTS as u64 * SLOT_BYTES;
/// A run's table: the entries' count at word 0, then from word 4 an entry of four words a
/// dispatch: its record's word in the records buffer, its program's most primitives, its
/// group cap, unused.
const RUN_TABLE_BYTES: u64 = 16 + RUN_SLOTS as u64 * 16;
pub(crate) const DRAW_ARGS_AT: u64 = 16;
/// The region table at the end of the output ([`REGIONS`]): word `1 + i` the first group of a
/// run's entry `i`, word [`OVERFLOW_WORD`] the count of entries cut short as the output was full.
/// No dispatch writes there ([`Buffers::group_cap`]).
const REGION_TABLE_BYTES: u64 = 2048;
const OVERFLOW_WORD: u64 = RUN_SLOTS as u64 + 1;
/// The indexed draw's arguments (the mesh vertex mode drawn indexed), after the draw's.
pub(crate) const DRAW_INDEXED_ARGS_AT: u64 = 32;

/// Structured word buffers: `D3DCompile` may be vkd3d-shader's, which lacks the
/// byte-address methods and embedded root signatures (`crate::indirect`).
const PREP: &str = r#"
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
[numthreads(1, 1, 1)]
void main() {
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
            for (uint k = 0; k < take; ++k) {
                slot_map[total + k] = k;
            }
        }
        total += take;
    }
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
"#;

/// [`PREP`] for a run of single-record indirect dispatches with no count, each with its own
/// program: one thread an entry of the run's table ([`RUN_TABLE_BYTES`]), its arguments to its
/// slot ([`SLOT_BYTES`]). The table is upload memory the list's recording fills draw by draw
/// after this pass is recorded (`Run::add`), and the GPU reads it when the list runs. Same
/// root signature as [`PREP`].
const RUN: &str = r#"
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
"#;

/// [`RUN`] with regions: one group of [`RUN_SLOTS`] threads, a thread an entry. Each entry's
/// part takes its groups' bytes and one group more (so its start, rounded up to a whole group of
/// its own program, stays inside it), summed over the entries before it in the group's memory;
/// its first group goes to the region table, which the compute step and the unpack vertex
/// program both read (`SV_VertexID` does not count a draw's first vertex on the host). An entry
/// past the output's end is cut to the groups that fit and counted (the count zeroed by the
/// process's first run: the output's memory starts undefined). Entries' word 3: their
/// program's bytes a group.
const REGIONS: &str = r#"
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
groupshared uint sums[256];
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
    for (uint d = 1; d < 256; d <<= 1) {
        uint v = i >= d ? sums[i - d] : 0;
        GroupMemoryBarrierWithGroupSync();
        sums[i] = min(sums[i] + v, 0x40000000u);
        GroupMemoryBarrierWithGroupSync();
    }
    if (!live) {
        return;
    }
    uint before = sums[i] - size;
    uint first = (before + gb - 1) / gb;
    uint start = first * gb;
    uint fit = start < usable ? (usable - start) / gb : 0;
    if (sums[i] >= 0x40000000u) {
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
"#;

/// A run of single-record indirect mesh dispatches with no count on one host list, their
/// records in one buffer: one prep pass ([`RUN`]) at the first makes every one's arguments, the
/// list's recording adding each to the pass's table as it comes. A run holds while nothing that
/// may write memory or order work is recorded between its dispatches
/// (`crate::host::HostList::end_mesh_runs`): a record a shader writes is read as arguments only
/// after a barrier, on the console as here, so none can change under the run.
pub(crate) struct Run {
    /// The list's number, its run count and the records' buffer.
    key: (u64, u64, u64),
    /// The table's CPU address: upload memory the list holds until its reset.
    table: usize,
    count: u32,
    /// Its dispatches have their own parts of the output ([`REGIONS`]).
    regions: bool,
}

impl Run {
    /// Whether the run takes one more dispatch of the list in the state `key`.
    pub(crate) fn takes(&self, key: (u64, u64, u64)) -> bool {
        self.key == key && self.count < RUN_SLOTS
    }

    /// The run goes on in another host list (`crate::list` `split_for_mesh`): its key there.
    pub(crate) fn rekey(&mut self, list: u64, runs: u64) {
        self.key = (list, runs, self.key.2);
    }

    /// Whether its dispatches have their own parts of the output: each names its entry of the
    /// region table (its slot + 1) in `b0`, and writes without waiting for the draw before.
    pub(crate) fn regions(&self) -> bool {
        self.regions
    }

    /// One more dispatch, its record at word `record` of the records' buffer, its program's
    /// groups `group_bytes` each: its slot.
    pub(crate) fn add(&mut self, record: u32, max_primitives: u32, cap: u32, group_bytes: u32) -> u32 {
        let slot = self.count;
        let table = self.table as *mut u32;
        // SAFETY: the list's upload memory of RUN_TABLE_BYTES, held until its reset, which
        // clears the state holding the run; the slot is below RUN_SLOTS (`Run::takes`).
        unsafe {
            let entry = table.add(4 + slot as usize * 4);
            entry.write(record);
            entry.add(1).write(max_primitives);
            entry.add(2).write(cap);
            entry.add(3).write(group_bytes);
            table.write(slot + 1);
        }
        self.count += 1;
        slot
    }
}

/// The end of a run on `list` (`crate::host::HostList::end_mesh_runs`): the arguments, left in
/// the indirect argument state by its prep ([`Buffers::start_run`]), back in the common state.
/// With regions the output too, left readable by the run's draws (its compute steps wrote it in
/// that state, each its own part); with `LARP_MESH_REGION_CHECK=1` the count of entries cut
/// short copied out first.
pub(crate) fn release_args(list: &HostList) {
    let Some(b) = buffers() else { return };
    let args = transition(&b.args, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COMMON);
    let l = &list.list;
    // SAFETY: an open list; our buffers, which live as long as the process.
    unsafe {
        if !b.regions() {
            l.ResourceBarrier(&[args]);
            return;
        }
        let readable = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        if let Some(check) = &b.check {
            l.ResourceBarrier(&[args, transition(&b.output, readable, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            l.CopyBufferRegion(&check.buffer, 0, &b.output, b.table_at + OVERFLOW_WORD * 4, 4);
            l.ResourceBarrier(&[transition(&b.output, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
            list.keep(&check.buffer);
        } else {
            l.ResourceBarrier(&[args, transition(&b.output, readable, D3D12_RESOURCE_STATE_COMMON)]);
        }
    }
}

/// `LARP_MESH_REGION_CHECK=1`: where the count of entries cut short is copied at each run's end.
pub(crate) struct Check {
    buffer: ID3D12Resource,
    /// The buffer's mapped first word.
    count: *const u32,
    logged: std::sync::atomic::AtomicU32,
}

impl Check {
    fn make(h: &crate::host::Host) -> Option<Check> {
        let buffer = h.read_back_buffer(Pool::Bind, 256)?;
        let mut at = std::ptr::null_mut();
        // SAFETY: a read-back buffer, mapped for the process's life.
        unsafe { buffer.Map(0, None, Some(&mut at)).ok()? };
        Some(Check { buffer, count: at.cast(), logged: std::sync::atomic::AtomicU32::new(0) })
    }

    /// Logs the count when it changed since last logged (the first values are the memory's
    /// before the first run's prep zeroed it), at most 32 times.
    fn note(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // SAFETY: the mapped word; the card writes it, a torn read is not possible for 4 bytes.
        let n = unsafe { self.count.read_volatile() };
        if self.logged.swap(n, Relaxed) != n && LOGGED.fetch_add(1, Relaxed) < 32 {
            tracing::info!(entries = n, "mesh emulation: run dispatches cut short so far, the output full (LARP_MESH_BUFFER_MB)");
        }
    }
}

pub(crate) struct Buffers {
    pub(crate) output: ID3D12Resource,
    pub(crate) output_gpu: u64,
    pub(crate) slot_map: ID3D12Resource,
    pub(crate) slot_map_gpu: u64,
    pub(crate) args: ID3D12Resource,
    pub(crate) args_gpu: u64,
    /// The mesh vertex mode's index buffer (`u1` of its compute step, then the indexed draw's),
    /// made only with `LARP_MESH_FAST=1`.
    pub(crate) ib: Option<ID3D12Resource>,
    pub(crate) ib_gpu: u64,
    pub(crate) ib_bytes: u64,
    prep_root: ID3D12RootSignature,
    prep_pso: ID3D12PipelineState,
    run_pso: ID3D12PipelineState,
    /// [`REGIONS`]'s, None if it did not compile (no regions then).
    region_pso: Option<ID3D12PipelineState>,
    /// The region table's byte offset in the output: where dispatches' parts end.
    table_at: u64,
    check: Option<Check>,
}

// SAFETY: D3D12 resources, root signatures and pipelines are free-threaded.
unsafe impl Send for Buffers {}
// SAFETY: as above.
unsafe impl Sync for Buffers {}

/// The emulation's buffers, made at the first emulated dispatch; None (said once) if they
/// cannot be.
pub(crate) fn buffers() -> Option<&'static Buffers> {
    static BUFFERS: OnceLock<Option<Buffers>> = OnceLock::new();
    BUFFERS
        .get_or_init(|| {
            let made = make();
            if made.is_none() {
                tracing::warn!("mesh emulation: no buffers, emulated mesh dispatches are dropped");
            }
            made
        })
        .as_ref()
}

/// Requested output buffer size in MiB from `LARP_MESH_BUFFER_MB`, clamped to `1..=1024`.
fn buffer_mb_override(value: Option<&std::ffi::OsStr>) -> Option<u64> {
    let raw = value?.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u64>().ok().map(|mb| mb.clamp(1, 1024))
}

/// 128 MiB (or `LARP_MESH_BUFFER_MB`), less where the card has no room.
fn output(h: &crate::host::Host) -> Option<(ID3D12Resource, u64)> {
    let custom = buffer_mb_override(std::env::var_os("LARP_MESH_BUFFER_MB").as_deref());
    let sizes: &[u64] = match custom {
        Some(mb) => &[mb, 64, 32, 16],
        None => &[128, 64, 32, 16],
    };
    sizes.iter().copied().find_map(|mb| h.uav_buffer(Pool::Bind, mb << 20).map(|b| (b, mb << 20)))
}

fn make() -> Option<Buffers> {
    let h = host()?;
    let (output, output_bytes) = output(h)?;
    let slot_map = h.uav_buffer(Pool::Bind, SLOT_MAP_BYTES)?;
    let args = h.uav_buffer(Pool::Bind, ARGS_BYTES)?;
    let (prep_root, prep_pso) = prep(&h.device, PREP, None)
        .inspect_err(|e| tracing::warn!(error = %e, "mesh emulation: no indirect prep pipeline"))
        .ok()?;
    let (_, run_pso) = prep(&h.device, RUN, Some(&prep_root))
        .inspect_err(|e| tracing::warn!(error = %e, "mesh emulation: no run prep pipeline"))
        .ok()?;
    let region_pso = prep(&h.device, REGIONS, Some(&prep_root))
        .inspect_err(|e| tracing::warn!(error = %e, "mesh emulation: no region prep pipeline, runs wait for each draw"))
        .ok()
        .map(|(_, pso)| pso);
    let check = if crate::perf_flags::mesh_region_check() { Check::make(h) } else { None };
    crate::host::name(&output, || format!("mesh emulation output {output_bytes:#x}"));
    crate::host::name(&slot_map, || "mesh emulation slot map".into());
    crate::host::name(&args, || "mesh emulation arguments".into());
    // SAFETY: live buffers.
    let (output_gpu, slot_map_gpu, args_gpu) =
        unsafe { (output.GetGPUVirtualAddress(), slot_map.GetGPUVirtualAddress(), args.GetGPUVirtualAddress()) };
    let ib_bytes = if crate::perf_flags::mesh_fast() {
        std::env::var("LARP_MESH_IB_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|mb| (1..=1024).contains(mb))
            .unwrap_or(64)
            << 20
    } else {
        0
    };
    let ib = (ib_bytes > 0).then(|| h.uav_buffer(Pool::Bind, ib_bytes)).flatten();
    if let Some(ib) = &ib {
        crate::host::name(ib, || format!("mesh vertex mode index buffer {ib_bytes:#x}"));
    }
    // SAFETY: a live buffer.
    let ib_gpu = ib.as_ref().map_or(0, |b| unsafe { b.GetGPUVirtualAddress() });
    let ib_bytes = if ib.is_some() { ib_bytes } else { 0 };
    tracing::info!(output_mb = output_bytes >> 20, index_mb = ib_bytes >> 20, "mesh emulation: buffers made");
    Some(Buffers {
        output,
        output_gpu,
        slot_map,
        slot_map_gpu,
        args,
        args_gpu,
        ib,
        ib_gpu,
        ib_bytes,
        prep_root,
        prep_pso,
        run_pso,
        region_pso,
        table_at: output_bytes - REGION_TABLE_BYTES,
        check,
    })
}

/// A prep pass's pipeline from `source`, on `root` if given, else on a root signature made for
/// it: 8 constants, two root SRVs, two root UAVs.
fn prep(
    device: &ID3D12Device,
    source: &str,
    root: Option<&ID3D12RootSignature>,
) -> windows::core::Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("mesh_emulation_prep"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text =
                unsafe { std::slice::from_raw_parts(errors.GetBufferPointer().cast::<u8>(), errors.GetBufferSize()) };
            tracing::warn!("mesh emulation: the prep shader did not compile: {}", String::from_utf8_lossy(text));
        }
        return Err(e);
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    let root = match root {
        Some(root) => root.clone(),
        None => crate::host::root_signature_from_params(
        device,
        &[
            crate::host::root_param_constants(0, 8),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
        ],
    )?,
    };
    // SAFETY: the blob's own bytes.
    unsafe {
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
            ..Default::default()
        })?;
        Ok((root, pso))
    }
}

impl Buffers {
    /// The groups whose slices fit in the output at once (before the region table).
    pub(crate) fn group_cap(&self, group_bytes: u32) -> u32 {
        (self.table_at / u64::from(group_bytes.max(4))).min(65_535) as u32
    }

    /// Whether runs give their dispatches parts of the output of their own ([`REGIONS`]).
    pub(crate) fn regions(&self) -> bool {
        self.region_pso.is_some() && self.ib.is_none() && crate::perf_flags::mesh_regions()
    }

    /// The region table's byte offset in the output, for `b0`'s word 2.
    pub(crate) fn table_at(&self) -> u32 {
        self.table_at as u32
    }

    /// [`Self::group_cap`] for the mesh vertex mode, whose index buffer holds `max_primitives`
    /// triangles of three 32-bit indices a group too: 0 without one.
    pub(crate) fn indexed_group_cap(&self, group_bytes: u32, max_primitives: u32) -> u32 {
        let ib = (self.ib_bytes / (u64::from(max_primitives.max(1)) * 12)).min(65_535) as u32;
        self.group_cap(group_bytes).min(ib)
    }

    /// The index buffer's view for the indexed draw.
    pub(crate) fn ib_view(&self) -> D3D12_INDEX_BUFFER_VIEW {
        D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: self.ib_gpu,
            SizeInBytes: u32::try_from(self.ib_bytes).unwrap_or(u32::MAX),
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        }
    }

    /// Before the compute step: the output out of the common state.
    pub(crate) fn before_compute(&self, list: &HostList) {
        let b = transition(&self.output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        // SAFETY: an open list; our buffers.
        unsafe {
            match &self.ib {
                Some(ib) => list.list.ResourceBarrier(&[
                    b,
                    transition(ib, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                ]),
                None => list.list.ResourceBarrier(&[b]),
            }
        };
        list.keep(&self.output);
        list.keep(&self.slot_map);
        if let Some(ib) = &self.ib {
            list.keep(ib);
        }
    }

    /// Before the next compute step in a regions run: the output back to writable
    /// from the readable state left by the previous draw.
    pub(crate) fn output_to_uav(&self, list: &HostList) {
        let b = transition(
            &self.output,
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        // SAFETY: an open list; our buffer.
        unsafe { list.list.ResourceBarrier(&[b]) };
        list.keep(&self.output);
        list.keep(&self.slot_map);
    }

    /// Between the steps: what the compute step wrote, readable by the vertex program.
    pub(crate) fn before_draw(&self, list: &HostList) {
        let b = transition(&self.output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        // SAFETY: an open list; our buffers.
        unsafe {
            match &self.ib {
                Some(ib) => list.list.ResourceBarrier(&[
                    b,
                    transition(ib, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDEX_BUFFER),
                ]),
                None => list.list.ResourceBarrier(&[b]),
            }
        };
    }

    /// After the draw: the output back in the common state.
    pub(crate) fn after_draw(&self, list: &HostList) {
        let b = transition(&self.output, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COMMON);
        // SAFETY: an open list; our buffers.
        unsafe {
            match &self.ib {
                Some(ib) => list.list.ResourceBarrier(&[
                    b,
                    transition(ib, D3D12_RESOURCE_STATE_INDEX_BUFFER, D3D12_RESOURCE_STATE_COMMON),
                ]),
                None => list.list.ResourceBarrier(&[b]),
            }
        };
    }

    /// The indirect prep pass over `max` records `stride` bytes apart at `records` (a word
    /// offset `at` into a buffer whose start is at `records`), the count at `count` if given:
    /// leaves [`Buffers::args`] as indirect arguments and the slot map readable by the compute
    /// step, until [`Buffers::after_indirect`]. Binds a compute root and
    /// pipeline of its own. False if the layout cannot be read so.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_indirect(
        &self,
        list: &HostList,
        (records, at): (u64, u64),
        count: Option<(u64, u64)>,
        stride: u32,
        max: u32,
        max_primitives: u32,
        group_cap: u32,
    ) -> bool {
        if stride % 4 != 0 || at % 4 != 0 || count.is_some_and(|(_, c)| c % 4 != 0) {
            return false;
        }
        let constants = [
            stride / 4,
            max,
            max_primitives,
            group_cap,
            u32::from(count.is_some()),
            u32::from(max > 1),
            (at / 4) as u32,
            count.map_or(0, |(_, c)| (c / 4) as u32),
        ];
        let l = &list.list;
        // SAFETY: an open list; the title's buffers are kept by the caller's list, ours live
        // as long as the process.
        unsafe {
            l.ResourceBarrier(&[
                transition(&self.args, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                transition(&self.slot_map, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            ]);
            l.SetComputeRootSignature(&self.prep_root);
            l.SetPipelineState(&self.prep_pso);
            l.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
            l.SetComputeRootShaderResourceView(1, records);
            l.SetComputeRootShaderResourceView(2, count.map_or(records, |(c, _)| c));
            l.SetComputeRootUnorderedAccessView(3, self.args_gpu);
            l.SetComputeRootUnorderedAccessView(4, self.slot_map_gpu);
            l.Dispatch(1, 1, 1);
            l.ResourceBarrier(&[
                transition(&self.args, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT),
                transition(&self.slot_map, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
            ]);
        }
        list.keep(&self.args);
        true
    }

    /// A run's prep ([`RUN`]) over the records in the buffer at host address `key.2`, recorded
    /// now with an empty table that [`Run::add`] fills: leaves [`Buffers::args`] in the indirect
    /// argument state for the run's dispatches, until the list's next command that ends the run
    /// ([`release_args`]). Binds a compute root and pipeline of its own. None if the list has no upload
    /// memory for the table.
    pub(crate) fn start_run(&self, list: &HostList, key: (u64, u64, u64)) -> Option<Run> {
        let (table_gpu, table) = list.scratch(RUN_TABLE_BYTES)?;
        // SAFETY: the list's upload memory, RUN_TABLE_BYTES of it.
        unsafe { table.cast::<u32>().write(0) };
        let regions = self.regions().then(|| self.region_pso.as_ref()).flatten();
        if let Some(check) = &self.check {
            check.note();
        }
        let l = &list.list;
        static COUNTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let zero_count = regions.is_some() && !COUNTED.swap(true, std::sync::atomic::Ordering::Relaxed);
        let constants = [self.table_at as u32, (self.table_at / 4) as u32, u32::from(zero_count), 0, 0, 0, 0, 0];
        let to_uav = |r: &ID3D12Resource| transition(r, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        // SAFETY: an open list; the records' buffer is kept by the caller's list, ours live as
        // long as the process, the table as long as the list.
        unsafe {
            match regions {
                Some(pso) => {
                    // the output writable for the run's compute steps, after whatever read it before
                    l.ResourceBarrier(&[to_uav(&self.args), to_uav(&self.output)]);
                    l.SetComputeRootSignature(&self.prep_root);
                    l.SetPipelineState(pso);
                    l.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
                    l.SetComputeRootShaderResourceView(1, key.2);
                    l.SetComputeRootShaderResourceView(2, table_gpu);
                    l.SetComputeRootUnorderedAccessView(3, self.args_gpu);
                    l.SetComputeRootUnorderedAccessView(4, self.output_gpu);
                    l.Dispatch(1, 1, 1);
                    // the region table written before the compute steps read it
                    let written = D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                                pResource: std::mem::transmute_copy(&self.output),
                            }),
                        },
                        ..Default::default()
                    };
                    l.ResourceBarrier(&[
                        transition(&self.args, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT),
                        written,
                    ]);
                    list.keep(&self.output);
                    list.keep(&self.slot_map);
                }
                None => {
                    l.ResourceBarrier(&[to_uav(&self.args)]);
                    l.SetComputeRootSignature(&self.prep_root);
                    l.SetPipelineState(&self.run_pso);
                    l.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
                    l.SetComputeRootShaderResourceView(1, key.2);
                    l.SetComputeRootShaderResourceView(2, table_gpu);
                    l.SetComputeRootUnorderedAccessView(3, self.args_gpu);
                    l.SetComputeRootUnorderedAccessView(4, self.slot_map_gpu);
                    l.Dispatch(RUN_SLOTS / 64, 1, 1);
                    l.ResourceBarrier(&[transition(&self.args, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT)]);
                }
            }
        }
        list.keep(&self.args);
        list.hold_mesh_args();
        Some(Run { key, table: table as usize, count: 0, regions: regions.is_some() })
    }

    /// After an indirect draw: the arguments and slot map back in the common state.
    pub(crate) fn after_indirect(&self, list: &HostList) {
        let b = [
            transition(&self.args, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COMMON),
            transition(&self.slot_map, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COMMON),
        ];
        // SAFETY: an open list; our buffers.
        unsafe { list.list.ResourceBarrier(&b) };
    }
}

#[cfg(test)]
mod tests {
    use super::buffer_mb_override;
    use std::ffi::OsStr;

    #[test]
    fn mesh_buffer_mb_override_parses_and_clamps() {
        assert_eq!(buffer_mb_override(None), None);
        assert_eq!(buffer_mb_override(Some(OsStr::new(" "))), None);
        assert_eq!(buffer_mb_override(Some(OsStr::new("bad"))), None);
        assert_eq!(buffer_mb_override(Some(OsStr::new("0"))), Some(1));
        assert_eq!(buffer_mb_override(Some(OsStr::new("64"))), Some(64));
        assert_eq!(buffer_mb_override(Some(OsStr::new("2048"))), Some(1024));
    }
}
