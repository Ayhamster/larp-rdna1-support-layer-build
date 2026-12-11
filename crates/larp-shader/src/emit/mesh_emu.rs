//! Ported from yoraudev/VIctory 9bfe067 (`crates/victory-shader/src/emit/mesh_emu.rs`), carried by
//! kalinizer/victory-polaris.
//!
//! Mesh shader emulation (`cs_6_6` + generated unpack `vs_6_6`) for SM 6.6
//! GPUs that lack hardware mesh shaders (`D3D12_MESH_SHADER_TIER_NOT_SUPPORTED`).
//!
//! An emulated mesh program (`MeshMode::Emulate`) compiles as a compute shader
//! (`cs_6_6`) with the console's `[numthreads(threads, 1, 1)]` and LDS, writing
//! packed primitive indices, per-vertex attributes (`OSG1`), and per-primitive
//! attributes (`PSG1`) into a fixed-stride per-group slice of a raw UAV buffer
//! at `u0, space 2` ([`MESH_EMU_SPACE`]):
//!
//! ```text
//! group g (byte offset = g * group_bytes):
//!   [0 .. index_bytes)                                  max_primitives x u32 (v0 | v1<<10 | v2<<20 | cull<<31)
//!   [index_bytes .. prim_offset_bytes)                  max_vertices x vertex_dwords x u32
//!   [prim_offset_bytes .. group_bytes)                  max_primitives x prim_dwords x u32
//! ```
//!
//! [`unpack_vertex_shader`] builds the matching `vs_6_6` that reads that raw
//! buffer at `t0, space 2` by `SV_VertexID`, culls bit-31 primitives via quiet
//! `NaN` on `SV_Position`, and emits every vertex and per-primitive attribute in
//! the exact signature layout the title's pixel shader (`ps_6_6`) expects.

use std::collections::BTreeMap;

use super::bitcode::{Attr, Bin, Cast, Term, pred};
use super::container::SigElement;
use super::shader::Shader;
use crate::ShaderError;
use crate::dxbc::{Container, FourCC, u32_at};

/// Sentinel `base_group` value in `b0, space 2` telling an emulated mesh
/// compute shader that reads `SV_GroupID` to look up its per-record group ID
/// in the `slot_map` raw SRV (`t0, space 2`).
pub const INDIRECT_SLOT_MAP_FLAG: u32 = u32::MAX;

/// Whether a console mesh shader (`HwStage::Ms`) translates to native `ms_6_6`
/// or to a compute + vertex emulation pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeshMode {
    #[default]
    Native,
    Emulate,
}

/// One vertex or per-primitive attribute stored in the emulated mesh buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshOutput {
    pub name: String,
    pub index: u32,
    pub kind: u8,
    pub comp: u8,
    pub interp: u8,
    pub row: Option<u32>,
    pub col: u8,
    pub cols: u8,
    /// Dword offset of channel 0 from the start of a vertex or primitive record.
    pub dword_offset: u32,
}

/// Memory layout and metadata emitted by an emulated mesh compute shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshEmu {
    pub threads: u32,
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub vertex_dwords: u32,
    pub prim_dwords: u32,
    pub reads_group_id: bool,
    pub vertex_outputs: Vec<MeshOutput>,
    pub prim_outputs: Vec<MeshOutput>,
}

impl MeshEmu {
    /// Bytes reserved per group for packed primitive index words.
    pub fn index_bytes(&self) -> u32 {
        self.max_primitives * 4
    }

    /// Byte offset of vertex attribute records within one group slice.
    pub fn vertex_offset_bytes(&self) -> u32 {
        self.index_bytes()
    }

    /// Stride in bytes of one vertex record.
    pub fn vertex_stride_bytes(&self) -> u32 {
        self.vertex_dwords * 4
    }

    /// Byte offset of per-primitive attribute records within one group slice.
    pub fn prim_offset_bytes(&self) -> u32 {
        self.index_bytes() + self.max_vertices * self.vertex_stride_bytes()
    }

    /// Stride in bytes of one per-primitive record.
    pub fn prim_stride_bytes(&self) -> u32 {
        self.prim_dwords * 4
    }

    /// Total bytes occupied by one threadgroup in the intermediate buffer.
    pub fn group_bytes(&self) -> u32 {
        self.prim_offset_bytes() + self.max_primitives * self.prim_stride_bytes()
    }
}

#[derive(Clone, Copy)]
pub(super) enum OutputSource {
    Vertex { dword_offset: u32, avail_cols: u8 },
    Prim { dword_offset: u32, avail_cols: u8 },
    Zero,
    /// Emulated barycentrics (`lower::EMULATED_BARYCENTRICS`): column c is 1 at corner c, 0 at
    /// the others.
    Weights,
    /// A vertex value at the triangle's corner `k` (1 or 2), not this vertex's
    /// (`lower::EMULATED_CORNER`).
    Corner { k: u32, dword_offset: u32, avail_cols: u8 },
}

pub(super) struct UnpackOutput {
    pub(super) sig: SigElement,
    pub(super) src: OutputSource,
}

/// The outputs a mesh program run as the vertex program ([`super::translate_mesh_vertex`])
/// writes for `ps_dxil`: as the unpack program's ([`unpack_vertex_shader`]), refused where an
/// input reads another corner's vertex (only the buffer has it).
pub(super) fn vertex_plan(emu: &MeshEmu, ps_dxil: Option<&[u8]>) -> Result<Vec<UnpackOutput>, ShaderError> {
    let plan = build_output_plan(emu, ps_dxil)?;
    if plan.iter().any(|o| matches!(o.src, OutputSource::Corner { .. })) {
        return Err(ShaderError::Unsupported { offset: 0, what: "mesh vertex mode: an input reads another corner" });
    }
    Ok(plan)
}

/// Generates a `vs_6_6` DXIL container that unpacks `emu`'s raw buffer (`t0,
/// space 2`) by `SV_VertexID` into the input signature expected by `ps_dxil`
/// (or rasterizer system values only for depth-only pipelines).
pub fn unpack_vertex_shader(emu: &MeshEmu, ps_dxil: Option<&[u8]>) -> Result<Vec<u8>, ShaderError> {
    if emu.max_vertices == 0 || emu.max_primitives == 0 {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "an empty mesh shader output",
        });
    }

    let plan = build_output_plan(emu, ps_dxil)?;

    let mut s = Shader::new(false);
    s.inputs = vec![SigElement {
        name: "SV_VertexID".into(),
        index: 0,
        kind: 1,
        comp: 5,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 1,
        usage: 1,
        half: false,
    }];
    s.outputs = plan.iter().map(|o| o.sig.clone()).collect();

    let buf = s.emu_srv_handle();
    let e = s.entry;
    let i32t = s.t.i32;
    let undef_i32 = s.m.undef(i32t);
    let vid = {
        let zero = s.m.i32(0);
        let z8 = s.m.i8(0);
        s.op(
            e,
            "loadInput.i32",
            Attr::ReadNone,
            i32t,
            4,
            &[zero, zero, z8, undef_i32],
        )
    };

    let k3 = s.m.i32(3);
    let tri = s.m.bin(e, Bin::UDiv, vid, k3);
    let corner = s.m.bin(e, Bin::URem, vid, k3);
    let (group_idx, prim_idx) = if emu.max_primitives == 1 {
        (tri, s.m.i32(0))
    } else {
        let mp = s.m.i32(emu.max_primitives);
        (
            s.m.bin(e, Bin::UDiv, tri, mp),
            s.m.bin(e, Bin::URem, tri, mp),
        )
    };

    // A run's dispatch drew from its own part of the output (`larp_gpu::mesh_emu` regions):
    // `b0`'s word 1 is its entry in the region table at byte b0.z of the output (`t0`), where
    // the run's prep wrote its first group; 0 for none. (`SV_VertexID` does not count the draw's
    // first vertex, so that cannot place it.)
    let group_idx = {
        let cbv = s.emu_cbv_handle();
        let k0 = s.m.i32(0);
        let row = s.op(e, "cbufferLoadLegacy.i32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[cbv, k0]);
        let entry = s.m.extract(e, row, 1);
        let table = s.m.extract(e, row, 2);
        let k2 = s.m.i32(2);
        let off = s.m.bin(e, Bin::Shl, entry, k2);
        let at = s.m.bin(e, Bin::Add, table, off);
        let mask1 = s.m.i8(1);
        let align4 = s.m.i32(4);
        let r = s.op(e, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[buf, at, undef_i32, mask1, align4]);
        let f = s.m.extract(e, r, 0);
        let first = s.m.cast(e, Cast::Bitcast, f, i32t);
        let named = s.m.cmp(e, pred::NE, entry, k0);
        let region = s.m.select(e, named, first, k0);
        s.m.bin(e, Bin::Add, group_idx, region)
    };
    let group_stride = s.m.i32(emu.group_bytes());
    let group_base = s.m.bin(e, Bin::Mul, group_idx, group_stride);
    let k2 = s.m.i32(2);
    let prim_byte = s.m.bin(e, Bin::Shl, prim_idx, k2);
    let idx_off = s.m.bin(e, Bin::Add, group_base, prim_byte);

    let idx_load = {
        let mask1 = s.m.i8(1);
        let align4 = s.m.i32(4);
        s.op(
            e,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            s.t.res_ret,
            139,
            &[buf, idx_off, undef_i32, mask1, align4],
        )
    };
    let idx_f = s.m.extract(e, idx_load, 0);
    let packed = s.m.cast(e, Cast::Bitcast, idx_f, i32t);
    let zero_i = s.m.i32(0);
    let culled = s.m.cmp(e, pred::SLT, packed, zero_i);

    let cull_bb = s.m.new_block();
    let draw_bb = s.m.new_block();
    s.m.terminate(e, Term::CondBr(culled, cull_bb, draw_bb));

    // Culled primitive: write quiet NaN to SV_Position so the rasterizer drops
    // the triangle regardless of depth-clip settings, and zero other outputs.
    for (id, out) in plan.iter().enumerate() {
        for c in 0..out.sig.cols {
            let (suffix, val) = if out.sig.kind == 3 {
                (".f32", s.m.f32(0x7FC0_0000))
            } else if out.sig.comp == 9 {
                (".f32", s.m.f32(0))
            } else {
                (".i32", zero_i)
            };
            let id_k = s.m.i32(id as u32);
            let col_k = s.m.i8(c);
            s.op(
                cull_bb,
                &format!("storeOutput{suffix}"),
                Attr::NoUnwind,
                s.t.void,
                5,
                &[id_k, zero_i, col_k, val],
            );
        }
    }
    s.m.terminate(cull_bb, Term::Ret);

    // Active primitive: load vertex and/or per-primitive attributes and store them.
    let needs_vert = plan
        .iter()
        .any(|o| matches!(o.src, OutputSource::Vertex { .. }));
    let needs_prim = plan
        .iter()
        .any(|o| matches!(o.src, OutputSource::Prim { .. }));

    let v_base = if needs_vert {
        let k10 = s.m.i32(10);
        let shift = s.m.bin(draw_bb, Bin::Mul, corner, k10);
        let shifted = s.m.bin(draw_bb, Bin::LShr, packed, shift);
        let mask = s.m.i32(0x3FF);
        let v_raw = s.m.bin(draw_bb, Bin::And, shifted, mask);
        let mv = s.m.i32(emu.max_vertices);
        let in_bounds = s.m.cmp(draw_bb, pred::IULT, v_raw, mv);
        let last_v = s.m.i32(emu.max_vertices - 1);
        let v_idx = s.m.select(draw_bb, in_bounds, v_raw, last_v);
        let v_stride = s.m.i32(emu.vertex_stride_bytes());
        let v_rel = s.m.bin(draw_bb, Bin::Mul, v_idx, v_stride);
        let v_off_base = s.m.i32(emu.vertex_offset_bytes());
        let v_off = s.m.bin(draw_bb, Bin::Add, v_off_base, v_rel);
        Some(s.m.bin(draw_bb, Bin::Add, group_base, v_off))
    } else {
        None
    };

    let p_base = if needs_prim {
        let p_stride = s.m.i32(emu.prim_stride_bytes());
        let p_rel = s.m.bin(draw_bb, Bin::Mul, prim_idx, p_stride);
        let p_off_base = s.m.i32(emu.prim_offset_bytes());
        let p_off = s.m.bin(draw_bb, Bin::Add, p_off_base, p_rel);
        Some(s.m.bin(draw_bb, Bin::Add, group_base, p_off))
    } else {
        None
    };

    // The records of the triangle's corners 0, 1 and 2, where an input of ours reads them.
    let mut corners = [None, None, None];
    for k in 0..=2u32 {
        if !plan.iter().any(|o| matches!(o.src, OutputSource::Corner { k: c, .. } if c == k)) {
            continue;
        }
        let shift = s.m.i32(10 * k);
        let shifted = s.m.bin(draw_bb, Bin::LShr, packed, shift);
        let mask = s.m.i32(0x3FF);
        let v_raw = s.m.bin(draw_bb, Bin::And, shifted, mask);
        let mv = s.m.i32(emu.max_vertices);
        let in_bounds = s.m.cmp(draw_bb, pred::IULT, v_raw, mv);
        let last_v = s.m.i32(emu.max_vertices - 1);
        let v_idx = s.m.select(draw_bb, in_bounds, v_raw, last_v);
        let v_stride = s.m.i32(emu.vertex_stride_bytes());
        let v_rel = s.m.bin(draw_bb, Bin::Mul, v_idx, v_stride);
        let v_off_base = s.m.i32(emu.vertex_offset_bytes());
        let v_off = s.m.bin(draw_bb, Bin::Add, v_off_base, v_rel);
        corners[k as usize] = Some(s.m.bin(draw_bb, Bin::Add, group_base, v_off));
    }

    let zero_f = s.m.f32(0);
    let align4 = s.m.i32(4);
    for (id, out) in plan.iter().enumerate() {
        if let OutputSource::Weights = out.src {
            for c in 0..out.sig.cols {
                // 1 >> (corner ^ c): 1 at corner c, 0 at the others.
                let ck = s.m.i32(u32::from(c));
                let x = s.m.bin(draw_bb, Bin::Xor, corner, ck);
                let one = s.m.i32(1);
                let w = s.m.bin(draw_bb, Bin::LShr, one, x);
                let f = s.m.cast(draw_bb, Cast::UiToFp, w, s.t.f32);
                let id_k = s.m.i32(id as u32);
                let col_k = s.m.i8(c);
                s.op(draw_bb, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &[id_k, zero_i, col_k, f]);
            }
            continue;
        }
        let (base, dword_offset, avail_cols) = match out.src {
            OutputSource::Weights => unreachable!(),
            OutputSource::Corner { k, dword_offset, avail_cols } => {
                (corners[k as usize].expect("corner base"), dword_offset, avail_cols)
            }
            OutputSource::Vertex {
                dword_offset,
                avail_cols,
            } => (v_base.expect("vertex base"), dword_offset, avail_cols),
            OutputSource::Prim {
                dword_offset,
                avail_cols,
            } => (p_base.expect("prim base"), dword_offset, avail_cols),
            OutputSource::Zero => {
                for c in 0..out.sig.cols {
                    let (suffix, val) = if out.sig.comp == 9 {
                        (".f32", zero_f)
                    } else {
                        (".i32", zero_i)
                    };
                    let id_k = s.m.i32(id as u32);
                    let col_k = s.m.i8(c);
                    s.op(
                        draw_bb,
                        &format!("storeOutput{suffix}"),
                        Attr::NoUnwind,
                        s.t.void,
                        5,
                        &[id_k, zero_i, col_k, val],
                    );
                }
                continue;
            }
        };

        let load_cols = out.sig.cols.min(avail_cols).min(4);
        let loaded = if load_cols > 0 {
            let addr = if dword_offset == 0 {
                base
            } else {
                let disp = s.m.i32(dword_offset * 4);
                s.m.bin(draw_bb, Bin::Add, base, disp)
            };
            let mask = s.m.i8((1u8 << load_cols) - 1);
            Some(s.op(
                draw_bb,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                139,
                &[buf, addr, undef_i32, mask, align4],
            ))
        } else {
            None
        };

        for c in 0..out.sig.cols {
            let (suffix, val) = match loaded {
                Some(agg) if c < load_cols => {
                    let f = s.m.extract(draw_bb, agg, u32::from(c));
                    if out.sig.comp == 9 {
                        (".f32", f)
                    } else {
                        (".i32", s.m.cast(draw_bb, Cast::Bitcast, f, i32t))
                    }
                }
                _ if out.sig.comp == 9 => (".f32", zero_f),
                _ => (".i32", zero_i),
            };
            let id_k = s.m.i32(id as u32);
            let col_k = s.m.i8(c);
            s.op(
                draw_bb,
                &format!("storeOutput{suffix}"),
                Attr::NoUnwind,
                s.t.void,
                5,
                &[id_k, zero_i, col_k, val],
            );
        }
    }
    s.m.terminate(draw_bb, Term::Ret);
    Ok(s.finish())
}

fn build_output_plan(
    emu: &MeshEmu,
    ps_dxil: Option<&[u8]>,
) -> Result<Vec<UnpackOutput>, ShaderError> {
    let mut plan = Vec::new();
    let mut occupied: BTreeMap<u32, u8> = BTreeMap::new();
    let mut next_row: u32 = 0;

    fn occupy(occupied: &mut BTreeMap<u32, u8>, next_row: &mut u32, row: u32, col: u8, cols: u8) {
        let mask = ((1u8 << cols.min(4)) - 1) << col.min(3);
        *occupied.entry(row).or_default() |= mask;
        *next_row = (*next_row).max(row + 1);
    }

    let mut emitted_sys: Vec<(u8, u32)> = Vec::new();

    if let Some(ps_bytes) = ps_dxil {
        let c = Container::parse(ps_bytes)?;
        let ps_inputs = match c.part(FourCC::ISG1) {
            Some(part) => super::signature(part.data)?,
            None => Vec::new(),
        };
        let ps_interps = c
            .part(FourCC::PSV0)
            .map(|p| psv_input_interps(p.data))
            .unwrap_or_default();

        for pi in &ps_inputs {
            if !matches!(pi.kind, 0 | 3 | 4 | 5 | 6 | 7) {
                continue;
            }
            // Inputs of ours for a pixel program translated without barycentrics.
            if pi.kind == 0 && pi.row.is_some() {
                let corner = pi
                    .name
                    .strip_prefix(super::lower::EMULATED_CORNER)
                    .and_then(|rest| {
                        let (k, name) = rest.split_once('_')?;
                        let k: u32 = k.parse().ok().filter(|k| (0..=2).contains(k))?;
                        Some((k, SigElement { name: name.into(), ..pi.clone() }))
                    });
                let src = if pi.name == super::lower::EMULATED_BARYCENTRICS {
                    Some(OutputSource::Weights)
                } else if let Some((k, of)) = corner {
                    let skip = |o: &MeshOutput| (pi.col >= o.col && pi.col - o.col < o.cols).then(|| pi.col - o.col);
                    Some(match find_mesh_output(&emu.vertex_outputs, &of) {
                        Some(o) if skip(o).is_some() => {
                            let d = skip(o).unwrap_or(0);
                            OutputSource::Corner { k, dword_offset: o.dword_offset + u32::from(d), avail_cols: o.cols - d }
                        }
                        // A per-primitive value is the same at every corner.
                        _ => match find_mesh_output(&emu.prim_outputs, &of) {
                            Some(o) if skip(o).is_some() => {
                                let d = skip(o).unwrap_or(0);
                                OutputSource::Prim { dword_offset: o.dword_offset + u32::from(d), avail_cols: o.cols - d }
                            }
                            _ => OutputSource::Zero,
                        },
                    })
                } else {
                    None
                };
                if let Some(src) = src {
                    let row = pi.row.unwrap_or(next_row);
                    let interp = match src {
                        OutputSource::Weights => ps_interps
                            .iter()
                            .find(|&&(r, c, k, _)| r == row && c == pi.col && k == pi.kind)
                            .map_or(pi.interp.max(2), |&(_, _, _, m)| m),
                        _ => 1,
                    };
                    occupy(&mut occupied, &mut next_row, row, pi.col, pi.cols);
                    plan.push(UnpackOutput {
                        sig: SigElement {
                            name: pi.name.clone(),
                            index: pi.index,
                            kind: 0,
                            comp: pi.comp,
                            interp,
                            row: Some(row),
                            col: pi.col,
                            cols: pi.cols,
                            usage: (1u8 << pi.cols) - 1,
                            half: false,
                        },
                        src,
                    });
                    continue;
                }
            }
            let (found, from_prim) = match find_mesh_output(&emu.vertex_outputs, pi) {
                Some(o) => (Some(o), false),
                None => match find_mesh_output(&emu.prim_outputs, pi) {
                    Some(o) => (Some(o), true),
                    None => (None, false),
                },
            };
            let row = pi.row.unwrap_or(next_row);
            let (col, cols) = if pi.kind == 3 {
                (0, 4)
            } else {
                (pi.col, pi.cols)
            };
            let src = match found {
                Some(o) if pi.kind == 3 => OutputSource::Vertex {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                },
                Some(o) if col >= o.col && (col - o.col) < o.cols => {
                    let skip = u32::from(col - o.col);
                    let avail_cols = o.cols - skip as u8;
                    let dword_offset = o.dword_offset + skip;
                    if from_prim {
                        OutputSource::Prim {
                            dword_offset,
                            avail_cols,
                        }
                    } else {
                        OutputSource::Vertex {
                            dword_offset,
                            avail_cols,
                        }
                    }
                }
                _ => OutputSource::Zero,
            };

            let ps_interp = ps_interps
                .iter()
                .find(|&&(r, c, k, _)| r == row && c == pi.col && k == pi.kind)
                .map(|&(_, _, _, m)| m)
                .unwrap_or(0);
            let interp = match pi.kind {
                3 => 4,
                4 | 5 => 1,
                6 | 7 => 2,
                _ => match ps_interp {
                    1 => 1,
                    2 | 3 | 6 => 2,
                    4 | 5 | 7 => 4,
                    _ if from_prim => 1,
                    _ if pi.comp == 9 => 2,
                    _ => 1,
                },
            };

            if pi.kind != 0 {
                emitted_sys.push((pi.kind, pi.index));
            }
            occupy(&mut occupied, &mut next_row, row, col, cols);
            plan.push(UnpackOutput {
                sig: SigElement {
                    name: pi.name.clone(),
                    index: pi.index,
                    kind: pi.kind,
                    comp: pi.comp,
                    interp,
                    row: Some(row),
                    col,
                    cols,
                    usage: (1u8 << cols) - 1,
                    half: false,
                },
                src,
            });
        }
    }

    for (outputs, from_prim) in [(&emu.vertex_outputs, false), (&emu.prim_outputs, true)] {
        for o in outputs {
            if !matches!(o.kind, 3..=7) {
                continue;
            }
            if emitted_sys.contains(&(o.kind, o.index)) {
                continue;
            }
            emitted_sys.push((o.kind, o.index));
            let mask = ((1u8 << o.cols.min(4)) - 1) << o.col.min(3);
            let (row, col) = match o.row {
                Some(r) if (occupied.get(&r).copied().unwrap_or(0) & mask) == 0 => (r, o.col),
                _ => (next_row, 0),
            };
            occupy(&mut occupied, &mut next_row, row, col, o.cols);
            let interp = match o.kind {
                3 => 4,
                4 | 5 => 1,
                _ if from_prim => 1,
                _ => 2,
            };
            let src = if from_prim {
                OutputSource::Prim {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                }
            } else {
                OutputSource::Vertex {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                }
            };
            plan.push(UnpackOutput {
                sig: SigElement {
                    name: o.name.clone(),
                    index: o.index,
                    kind: o.kind,
                    comp: o.comp,
                    interp,
                    row: Some(row),
                    col,
                    cols: o.cols,
                    usage: (1u8 << o.cols) - 1,
                    half: false,
                },
                src,
            });
        }
    }

    if !plan.iter().any(|o| o.sig.kind == 3) {
        let row = next_row;
        plan.push(UnpackOutput {
            sig: SigElement {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp: 4,
                row: Some(row),
                col: 0,
                cols: 4,
                usage: 0xF,
                half: false,
            },
            src: OutputSource::Zero,
        });
    }

    Ok(plan)
}

fn find_mesh_output<'a>(outputs: &'a [MeshOutput], pi: &SigElement) -> Option<&'a MeshOutput> {
    let matches = |o: &&MeshOutput| {
        if pi.kind != 0 {
            o.kind == pi.kind && o.index == pi.index
        } else {
            o.kind == 0 && o.index == pi.index && o.name.eq_ignore_ascii_case(&pi.name)
        }
    };
    outputs
        .iter()
        .find(|o| matches(o) && o.col == pi.col)
        .or_else(|| outputs.iter().find(matches))
}

/// Reads `(row, col, kind, interp)` tuples for `PSV0` input signature elements.
pub(super) fn psv_input_interps(psv: &[u8]) -> Vec<(u32, u8, u8, u8)> {
    let Ok(info_size) = u32_at(psv, 0).map(|n| n as usize) else {
        return Vec::new();
    };
    if info_size < 32 || psv.len() < 4 + info_size {
        return Vec::new();
    }
    let input_count = usize::from(psv[4 + 28]);
    let mut at = 4 + info_size;
    let Ok(binding_count) = u32_at(psv, at).map(|n| n as usize) else {
        return Vec::new();
    };
    at += 4;
    if binding_count > 0 {
        let Ok(entry_size) = u32_at(psv, at).map(|n| n as usize) else {
            return Vec::new();
        };
        at += 4;
        at = match binding_count
            .checked_mul(entry_size)
            .and_then(|n| at.checked_add(n))
        {
            Some(next) if next <= psv.len() => next,
            _ => return Vec::new(),
        };
    }
    let Ok(string_bytes) = u32_at(psv, at).map(|n| n as usize) else {
        return Vec::new();
    };
    at += 4;
    if at + string_bytes > psv.len() {
        return Vec::new();
    }
    at += string_bytes;
    let Ok(indices_count) = u32_at(psv, at).map(|n| n as usize) else {
        return Vec::new();
    };
    at += 4;
    if at + indices_count * 4 > psv.len() {
        return Vec::new();
    }
    at += indices_count * 4;
    if at + 4 > psv.len() {
        return Vec::new();
    }
    let Ok(elem_size) = u32_at(psv, at).map(|n| n as usize) else {
        return Vec::new();
    };
    at += 4;
    if elem_size < 14 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for k in 0..input_count {
        let Some(e) = psv.get(at + k * elem_size..at + (k + 1) * elem_size) else {
            break;
        };
        let alloc = e[10];
        if alloc & 0x40 == 0 {
            continue;
        }
        let row = u32::from(e[9]);
        let col = (alloc >> 4) & 3;
        let kind = e[11];
        let interp = e[13];
        out.push((row, col, kind, interp));
    }
    out
}

#[cfg(test)]
mod corpus {
    /// `LARP_MESH_CORPUS=<dir of *.mesh.cdxil> [LARP_MESH_OUT=<dir>] cargo test -p larp-shader
    /// mesh_vs_corpus -- --ignored --nocapture`: each mesh container as the index-only compute
    /// step and as the vertex program of its draw (no pixel program: the position only), both
    /// checked by the DXIL validator when it loads; refusals and failures counted by reason.
    #[test]
    #[ignore]
    fn mesh_vs_corpus() {
        let Some(dir) = std::env::var_os("LARP_MESH_CORPUS") else { return };
        let out = std::env::var_os("LARP_MESH_OUT").map(std::path::PathBuf::from);
        // The validator loads on Windows only; elsewhere write the outputs and run `dxv` on them.
        #[cfg(windows)]
        let mut v = super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref()).ok();
        #[cfg(not(windows))]
        let mut v: Option<super::super::validator::Validator> = None;
        println!("validator: {}", if v.is_some() { "loaded" } else { "NOT loaded" });
        let mut reasons = std::collections::BTreeMap::<String, u32>::new();
        let (mut ok, mut all) = (0, 0);
        let mut paths: Vec<_> = std::fs::read_dir(dir).expect("corpus").map(|e| e.expect("entry").path()).collect();
        paths.sort();
        for path in paths {
            if !path.to_string_lossy().ends_with(".mesh.cdxil") {
                continue;
            }
            all += 1;
            let bytes = std::fs::read(&path).expect("read");
            let stem = path.file_name().unwrap().to_string_lossy().replace(".mesh.cdxil", "");
            let mut note = |r: String| *reasons.entry(r).or_default() += 1;
            let cs = match super::super::translate_mesh_index_only(&bytes) {
                Ok(h) => h,
                Err(e) => { note(format!("index only: {e}")); continue; }
            };
            let Some(emu) = &cs.mesh_emu else { note("no layout".into()); continue };
            let vs = match super::super::translate_mesh_vertex(&bytes, emu, None) {
                Ok(h) => h,
                Err(e) => { note(format!("vertex: {e}")); continue; }
            };
            if let Some(v) = v.as_mut() {
                let mut c = cs.dxil.clone();
                if let Err(e) = v.validate(&mut c) {
                    note(format!("index only invalid: {}", e.lines().next().unwrap_or("")));
                    continue;
                }
                let mut d = vs.dxil.clone();
                if let Err(e) = v.validate(&mut d) {
                    note(format!("vertex invalid: {}", e.lines().take(2).collect::<Vec<_>>().join(" | ")));
                    if let Some(o) = &out {
                        std::fs::write(o.join(format!("{stem}.bad.vs.dxil")), &vs.dxil).unwrap();
                    }
                    continue;
                }
            }
            // the indexed vertex program: refused where an output needs the corner, else valid
            match super::super::translate_mesh_vertex_indexed(&bytes, emu, None) {
                Err(e) => note(format!("(info) indexed: {e}")),
                Ok(ix) => {
                    if let Some(v) = v.as_mut() {
                        let mut d = ix.dxil.clone();
                        if let Err(e) = v.validate(&mut d) {
                            note(format!("indexed vertex invalid: {}", e.lines().take(2).collect::<Vec<_>>().join(" | ")));
                            continue;
                        }
                    }
                    note("(info) indexed: ok".into());
                    if let Some(o) = &out {
                        std::fs::write(o.join(format!("{stem}.imvs.dxil")), &ix.dxil).unwrap();
                    }
                }
            }
            ok += 1;
            if let Some(o) = &out {
                std::fs::write(o.join(format!("{stem}.io.cs.dxil")), &cs.dxil).unwrap();
                std::fs::write(o.join(format!("{stem}.mvs.dxil")), &vs.dxil).unwrap();
            }
        }
        println!("mesh vertex mode: {ok} of {all}");
        for (r, n) in &reasons {
            println!("  {n:6}  {r}");
        }
    }

    /// `LARP_MESH_CORPUS=<dir of *.mesh.cdxil> LARP_MESH_OUT=<dir> cargo test -p larp-shader
    /// mesh_emu_corpus -- --ignored --nocapture`: each mesh container translated by emulation,
    /// its compute program and unpack vertex program (no pixel program) written for `dxv`, and
    /// the failures counted by reason.
    #[test]
    #[ignore]
    fn mesh_emu_corpus() {
        let Some(dir) = std::env::var_os("LARP_MESH_CORPUS") else { return };
        let out = std::env::var_os("LARP_MESH_OUT").map(std::path::PathBuf::from);
        let mut reasons = std::collections::BTreeMap::<String, u32>::new();
        let (mut ok, mut all) = (0, 0);
        for entry in std::fs::read_dir(dir).expect("corpus") {
            let path = entry.expect("entry").path();
            if !path.to_string_lossy().ends_with(".mesh.cdxil") {
                continue;
            }
            all += 1;
            let bytes = std::fs::read(&path).expect("read");
            let stem = path.file_name().unwrap().to_string_lossy().replace(".mesh.cdxil", "");
            match super::super::translate_mesh_emulated(&bytes) {
                Ok(h) => {
                    let Some(emu) = &h.mesh_emu else {
                        *reasons.entry("no layout".into()).or_default() += 1;
                        continue;
                    };
                    match super::unpack_vertex_shader(emu, None) {
                        Ok(vs) => {
                            ok += 1;
                            if let Some(o) = &out {
                                std::fs::write(o.join(format!("{stem}.cs.dxil")), &h.dxil).unwrap();
                                std::fs::write(o.join(format!("{stem}.vs.dxil")), &vs).unwrap();
                            }
                        }
                        Err(e) => *reasons.entry(format!("unpack: {e}")).or_default() += 1,
                    }
                }
                Err(e) => *reasons.entry(e.to_string()).or_default() += 1,
            }
        }
        println!("mesh emulation corpus: {ok} of {all} translated");
        for (r, n) in reasons {
            println!("  {n:6}  {r}");
        }
    }
}

#[cfg(test)]
mod timing {
    /// `LARP_CORPUS=<dir of *.cdxil> cargo test --release -p larp-shader translate_timing -- --ignored
    /// --nocapture`: every container translated as the runner does first (no variant), the
    /// total and the slowest ten timed; with `LARP_CORPUS_OUT`, each result (its DXIL, or
    /// the refusal) written there for comparing builds.
    #[test]
    #[ignore]
    fn translate_timing() {
        let Some(dir) = std::env::var_os("LARP_CORPUS") else { return };
        if let Some(w) = std::env::var("LARP_HOST_WAVE").ok().and_then(|w| w.parse().ok()) {
            crate::emit::set_host_max_wave(w);
        }
        let out = std::env::var_os("LARP_CORPUS_OUT").map(std::path::PathBuf::from);
        let mut times = Vec::new();
        let (mut ok, mut failed) = (0u32, 0u32);
        let start = std::time::Instant::now();
        for entry in std::fs::read_dir(dir).expect("corpus") {
            let path = entry.expect("entry").path();
            if !path.to_string_lossy().ends_with(".cdxil") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("read");
            let t = std::time::Instant::now();
            let r = super::super::translate(&bytes);
            let elapsed = t.elapsed();
            match &r {
                Ok(_) => ok += 1,
                Err(_) => failed += 1,
            }
            if let Some(o) = &out {
                let name = path.file_name().unwrap().to_string_lossy().replace(".cdxil", ".out");
                let body = match r {
                    Ok(h) => h.dxil,
                    Err(e) => e.to_string().into_bytes(),
                };
                std::fs::write(o.join(name), body).unwrap();
            }
            times.push((elapsed, path.file_name().unwrap().to_string_lossy().into_owned()));
        }
        times.sort_by(|a, b| b.0.cmp(&a.0));
        println!("translate timing: {ok} translated, {failed} refused, {:.2?} in all", start.elapsed());
        for (d, name) in times.iter().take(10) {
            println!("  {d:>10.2?} {name}");
        }
    }
}
