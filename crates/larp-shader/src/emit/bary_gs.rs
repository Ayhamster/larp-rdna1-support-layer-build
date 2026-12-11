//! The geometry shader that gives a pixel program translated without barycentrics
//! (`lower::set_emulate_barycentrics`: a GTX 10 series card) what it reads in their place
//! when the title draws it after a vertex shader of its own: the corner weights
//! (`lower::EMULATED_BARYCENTRICS`, column c 1 at corner c and 0 at the others) and
//! corners 1 and 2 of constant inputs (`lower::EMULATED_CORNER`). Each triangle comes in
//! and goes out as it is, its vertices in their order: corner 0 is the first, which the
//! host takes a constant input from (the provoking vertex), as `lower::barycentric` orders
//! the corners.
//!
//! Its outputs are the pixel program's inputs, register for register, each taken from
//! the vertex shader's output of the same semantic; its inputs are the vertex shader's
//! outputs. The mesh path writes the same inputs from its unpack vertex program
//! (`mesh_emu::unpack_vertex_shader`).

use super::bitcode::{Attr, V};
use super::container::SigElement;
use super::shader::{Geometry, Shader};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC};

/// The scalars a geometry shader may emit per invocation (vertices times output components).
const MAX_SCALARS: u32 = 1024;

/// Where an output's columns come from.
#[derive(Clone, Copy)]
enum Src {
    /// The vertex shader's output `id` from column `col` on, at each vertex.
    Pass { id: usize, col: u8 },
    /// Corner `k` of the vertex shader's output `id` from column `col` on, at every vertex.
    Corner { k: usize, id: usize, col: u8 },
    /// Column c is 1 at vertex c.
    Weights,
    /// The triangle's number.
    Primitive,
    Zero,
}

/// The geometry shader (a DXIL container) between the translated vertex shader `vs` and
/// pixel shader `ps` (both as [`super::HostShader::dxil`]), for a pixel shader that reads
/// emulated barycentrics. An error where the two do not link through it.
pub fn barycentric_gs(vs: &[u8], ps: &[u8]) -> Result<Vec<u8>, ShaderError> {
    let unsupported = |what| ShaderError::Unsupported { offset: 0, what };
    let sig = |dxil: &[u8], fourcc| -> Result<Vec<SigElement>, ShaderError> {
        let c = Container::parse(dxil)?;
        match c.part(fourcc) {
            Some(part) => super::signature(part.data),
            None => Ok(Vec::new()),
        }
    };
    let mut inputs = sig(vs, FourCC::OSG1)?;
    let ps_inputs = sig(ps, FourCC::ISG1)?;
    let interps = Container::parse(ps)?
        .part(FourCC::PSV0)
        .map(|p| super::mesh_emu::psv_input_interps(p.data))
        .unwrap_or_default();
    if inputs.iter().any(|e| e.row.is_none()) {
        return Err(unsupported("a vertex shader output without a register"));
    }
    for e in &mut inputs {
        // Interpolation as `emit_program` declares a vertex shader's outputs; a geometry
        // shader's inputs carry the same modes (as `rect::build`).
        e.interp = match (e.kind, e.comp) {
            (3, _) => 4,
            (0 | 6 | 7, 9) => 2,
            (0, _) => 1,
            _ => 0,
        };
        e.usage = (1 << e.cols) - 1;
    }
    // One mode a row (DXIL's packing rule; a geometry shader's inputs are not interpolated):
    // constant in a row with an integer (whose only valid mode it is), else the row's first.
    for k in 0..inputs.len() {
        let row = inputs[k].row;
        let mode = if inputs.iter().any(|o| o.row == row && o.kind == 0 && o.comp != 9) {
            1
        } else {
            inputs.iter().find(|o| o.row == row).map_or(inputs[k].interp, |o| o.interp)
        };
        if inputs[k].kind == 0 {
            inputs[k].interp = mode;
        }
    }
    let Some(position) = inputs.iter().position(|e| e.kind == 3) else {
        return Err(unsupported("a vertex shader without a position"));
    };

    // The vertex shader's output holding column `col` of semantic `of`.
    let find = |of: &SigElement, col: u8| {
        inputs.iter().enumerate().find_map(|(id, o)| {
            let same = if of.kind == 0 { o.kind == 0 && o.name == of.name && o.index == of.index } else { o.kind == of.kind && o.index == of.index };
            (same && col >= o.col && col < o.col + o.cols).then_some((id, col - o.col))
        })
    };
    let mut outputs: Vec<(SigElement, Src)> = Vec::new();
    let mut described: Vec<bool> = Vec::new();
    for pi in ps_inputs.iter().filter(|e| e.row.is_some()) {
        let mode = interps
            .iter()
            .find(|&&(r, c, k, _)| Some(r) == pi.row && c == pi.col && k == pi.kind)
            .map(|&(_, _, _, m)| m);
        let corner = (pi.kind == 0)
            .then(|| pi.name.strip_prefix(super::lower::EMULATED_CORNER))
            .flatten()
            .and_then(|rest| {
                let (k, name) = rest.split_once('_')?;
                let k: usize = k.parse().ok().filter(|k| (0..=2).contains(k))?;
                Some((k, SigElement { name: name.into(), ..pi.clone() }))
            });
        let (src, interp) = if pi.kind == 0 && pi.name == super::lower::EMULATED_BARYCENTRICS {
            (Src::Weights, mode.unwrap_or(pi.interp.max(2)))
        } else if let Some((k, of)) = corner {
            let src = find(&of, of.col).map_or(Src::Zero, |(id, col)| Src::Corner { k, id, col });
            (src, 1)
        } else if pi.kind == 10 {
            (Src::Primitive, 1)
        } else if matches!(pi.kind, 0 | 3 | 4 | 5 | 6 | 7) {
            let src = find(pi, pi.col).map_or(Src::Zero, |(id, col)| Src::Pass { id, col });
            let fallback = if pi.kind == 3 { 4 } else { pi.interp };
            (src, mode.unwrap_or(fallback))
        } else {
            continue;
        };
        outputs.push((SigElement { interp, usage: (1 << pi.cols) - 1, ..pi.clone() }, src));
        described.push(mode.is_some());
    }
    // Elements packed in one row share its interpolation: one the pixel program's PSV does
    // not describe takes that of one it does.
    for k in 0..outputs.len() {
        if described[k] {
            continue;
        }
        let (row, kind) = (outputs[k].0.row, outputs[k].0.kind);
        if let Some(mode) = (0..outputs.len())
            .find(|&j| described[j] && outputs[j].0.row == row && outputs[j].0.kind == kind)
            .map(|j| outputs[j].0.interp)
        {
            outputs[k].0.interp = mode;
        }
    }
    // The rasterizer needs the position whether or not the pixel program reads it.
    if !outputs.iter().any(|(e, _)| e.kind == 3) {
        let row = outputs.iter().filter_map(|(e, _)| e.row).map(|r| r + 1).max().unwrap_or(0);
        let e = SigElement { row: Some(row), col: 0, ..inputs[position].clone() };
        outputs.push((e, Src::Pass { id: position, col: 0 }));
    }
    let scalars: u32 = outputs.iter().map(|(e, _)| u32::from(e.cols)).sum();
    if scalars * 3 > MAX_SCALARS {
        return Err(unsupported("more pixel inputs than a geometry shader emits for a triangle"));
    }

    let mut s = Shader::new(false);
    s.geometry = Some(Geometry { max_vertices: 3 });
    s.inputs = inputs;
    s.outputs = outputs.iter().map(|(e, _)| e.clone()).collect();
    let b = s.entry;
    let primitive = outputs
        .iter()
        .any(|(_, src)| matches!(src, Src::Primitive))
        .then(|| s.op(b, "primitiveID.i32", Attr::ReadNone, s.t.i32, 108, &[]));
    let stream = s.m.i8(0);
    for vertex in 0..3u32 {
        for (out, (e, src)) in outputs.iter().enumerate() {
            let float = e.comp == 9;
            for c in 0..e.cols {
                let value = match *src {
                    Src::Pass { id, col } => column(&mut s, id, col + c, vertex, float),
                    Src::Corner { k, id, col } => column(&mut s, id, col + c, k as u32, float),
                    Src::Weights => s.m.f32(if u32::from(c) == vertex { 1f32.to_bits() } else { 0 }),
                    Src::Primitive => primitive.unwrap_or_else(|| s.m.i32(0)),
                    Src::Zero => {
                        if float {
                            s.m.f32(0)
                        } else {
                            s.m.i32(0)
                        }
                    }
                };
                let name = if float { "storeOutput.f32" } else { "storeOutput.i32" };
                let args = [s.m.i32(out as u32), s.m.i32(0), s.m.i8(c), value];
                s.op(b, name, Attr::NoUnwind, s.t.void, 5, &args);
            }
        }
        s.op(b, "emitStream", Attr::NoUnwind, s.t.void, 97, &[stream]);
    }
    s.op(b, "cutStream", Attr::NoUnwind, s.t.void, 98, &[stream]);
    s.m.terminate(b, super::bitcode::Term::Ret);
    Ok(s.finish())
}

/// Column `col` of the vertex shader's output `id` at `vertex`, as the output's type
/// (`float`): a column past the element's reads zero.
fn column(s: &mut Shader, id: usize, col: u8, vertex: u32, float: bool) -> V {
    let e = &s.inputs[id];
    if col >= e.cols {
        return if float { s.m.f32(0) } else { s.m.i32(0) };
    }
    let input_float = e.comp == 9;
    let (name, ty) = if input_float { ("loadInput.f32", s.t.f32) } else { ("loadInput.i32", s.t.i32) };
    let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), s.m.i32(vertex)];
    let entry = s.entry;
    let v = s.op(entry, name, Attr::ReadNone, ty, 4, &args);
    match (input_float, float) {
        (true, false) => s.m.cast(entry, super::bitcode::Cast::Bitcast, v, s.t.i32),
        (false, true) => s.m.cast(entry, super::bitcode::Cast::Bitcast, v, s.t.f32),
        _ => v,
    }
}

/// Whether the translated pixel shader `ps` reads emulated barycentrics or corners (inputs
/// of ours a title vertex shader does not write; [`barycentric_gs`] does).
pub fn reads_emulated_barycentrics(ps: &[u8]) -> bool {
    let Ok(c) = Container::parse(ps) else { return false };
    let Some(Ok(inputs)) = c.part(FourCC::ISG1).map(|p| super::signature(p.data)) else { return false };
    inputs.iter().any(|e| {
        e.kind == 0 && (e.name == super::lower::EMULATED_BARYCENTRICS || e.name.starts_with(super::lower::EMULATED_CORNER))
    })
}

#[cfg(test)]
mod corpus {
    /// `LARP_GS_PAIRS=<file of "vs ps" hashes a line> LARP_GS_DIR=<dir of <hash>.vertex.dxil and
    /// <hash>.pixel.dxil> LARP_GS_OUT=<dir> cargo test -p larp-shader barycentric_gs_corpus --
    /// --ignored --nocapture`: the geometry stage of each pair, written for `dxv`.
    #[test]
    #[ignore]
    fn barycentric_gs_corpus() {
        let (Some(pairs), Some(dir), Some(out)) =
            (std::env::var_os("LARP_GS_PAIRS"), std::env::var_os("LARP_GS_DIR"), std::env::var_os("LARP_GS_OUT"))
        else {
            return;
        };
        let (dir, out) = (std::path::PathBuf::from(dir), std::path::PathBuf::from(out));
        let mut reasons = std::collections::BTreeMap::<String, u32>::new();
        let (mut ok, mut all) = (0, 0);
        for line in std::fs::read_to_string(pairs).expect("pairs").lines() {
            let Some((vs, ps)) = line.split_once(' ') else { continue };
            let (Ok(v), Ok(p)) = (
                std::fs::read(dir.join(format!("{vs}.vertex.dxil"))),
                std::fs::read(dir.join(format!("{ps}.pixel.dxil"))),
            ) else {
                *reasons.entry("not saved".into()).or_default() += 1;
                continue;
            };
            all += 1;
            if !super::reads_emulated_barycentrics(&p) {
                *reasons.entry("pixel reads none".into()).or_default() += 1;
                continue;
            }
            match super::barycentric_gs(&v, &p) {
                Ok(gs) => {
                    ok += 1;
                    std::fs::write(out.join(format!("{vs}-{ps}.gs.dxil")), gs).unwrap();
                }
                Err(e) => *reasons.entry(e.to_string()).or_default() += 1,
            }
        }
        println!("barycentric gs corpus: {ok} of {all} made; {reasons:?}");
    }
}
