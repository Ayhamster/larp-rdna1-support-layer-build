//! Real fullscreen triangles sampling small UNORM grey and colour ramps.
//! Use the same shader, PSO, root constants and blend state as the presenter.
use super::*;
use crate::host::transition;
use crate::rdna1_check::{Gpu, copy_location, read, readback, resource, upload};

const W: u32 = 256;
const H: u32 = 5;
// Approximate display values from the indoor and street reports plus
// deliberate saturated and near-white controls. No title assets.
const PROBES: [[u8; 3]; 10] = [
    [57, 99, 157], [79, 133, 202], [28, 48, 77], [222, 196, 148], [229, 219, 202],
    [92, 119, 77], [255, 12, 12], [8, 26, 224], [24, 22, 21], [246, 250, 251],
];
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

fn ramps() -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..H {
        for x in 0..=255u8 {
            let pixel = match y {
                0 => [x, x, x, 255],
                1 => [x, x / 2, x / 3, 255],
                2 => [x / 2, x / 4, x, 255],
                3 => [x / 3, x, 0, x],
                _ => {
                    let [r, g, b] = PROBES[usize::from(x) % PROBES.len()];
                    [r, g, b, 255]
                }
            };
            data.extend_from_slice(&pixel);
        }
    }
    data
}

fn draw(
    gpu: &Gpu,
    pass: &Pass,
    pso: &ID3D12PipelineState,
    data: &[u8],
    params: [u32; 4],
) -> Vec<u8> {
    let device = &gpu.device;
    let (_alloc, list) = gpu.list();
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(W), Height: H, DepthOrArraySize: 1, MipLevels: 1, Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..Default::default()
    };
    let plane = resource(device, D3D12_HEAP_TYPE_DEFAULT, &desc, D3D12_RESOURCE_STATE_COPY_DEST);
    let back = resource(device, D3D12_HEAP_TYPE_DEFAULT, &D3D12_RESOURCE_DESC {
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..desc
    }, D3D12_RESOURCE_STATE_RENDER_TARGET);
    let fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        Offset: 0,
        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: FORMAT, Width: W, Height: H, Depth: 1, RowPitch: W * 4 },
    };
    assert_eq!(data.len(), (W * H * 4) as usize);
    let src = upload(device, data);
    let result = readback(device, data.len() as u64);
    // SAFETY: 1024-byte rows are aligned. Every object (including view
    // heaps and the command allocator) outlives submission and readback.
    unsafe {
        list.CopyTextureRegion(&copy_location(&plane, None), 0, 0, 0, &copy_location(&src, Some(fp)), None);
        list.ResourceBarrier(&[transition(&plane, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)]);
        let rtv: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default()
        }).expect("presentation RTV heap");
        let target = rtv.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&back, None, target);
        device.CreateShaderResourceView(&plane, None, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu });
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetGraphicsRootSignature(&pass.root);
        list.SetPipelineState(pso);
        list.SetGraphicsRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu });
        list.SetGraphicsRoot32BitConstants(1, 4, params.as_ptr().cast(), 0);
        list.ClearRenderTargetView(target, &[0.0; 4], None);
        list.OMSetRenderTargets(1, Some(&target), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT {
            Width: W as f32, Height: H as f32, MaxDepth: 1.0, ..Default::default()
        }]);
        list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 }]);
        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        list.DrawInstanced(3, 1, 0, 0);
        list.ResourceBarrier(&[transition(&back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyTextureRegion(&copy_location(&result, Some(fp)), 0, 0, 0, &copy_location(&back, None), None);
        gpu.submit(&list);
    }
    read(&result)
}

fn close(actual: &[u8], expected: &[u8], what: &str) {
    assert_eq!(actual.len(), expected.len());
    for (i, (&a, &b)) in actual.iter().zip(expected).enumerate() {
        assert!(a.abs_diff(b) <= 1, "{what} texel {} channel {} got {a}, expected {b}", i / 4, i % 4);
    }
}

pub(crate) fn check(gpu: &Gpu) {
    let device = &gpu.device;
    let pass = Pass::new(device).expect("presentation root");
    let data = ramps();
    let mut from_system = None;
    let mut day_system = None;
    for embedded in [false, true] {
        if embedded && (VERTEX.is_empty() || PIXEL.is_empty()) {
            eprintln!("  No embedded plane shaders in this build. System compiler only.");
            continue;
        }
        let pso = |blend| if embedded {
            pass.create(device, FORMAT, blend, VERTEX, PIXEL)
        } else {
            pass.compile(device, FORMAT, blend)
        }.expect("presentation pipeline");
        let scene = pso(false);
        let hud = pso(true);
        let render = |hdr, blend, grade, ev, lift| draw(
            gpu, &pass, if blend { &hud } else { &scene }, &data, parameters(hdr, blend, grade, ev, 203.0, lift)
        );
        let previous = render(false, false, Grade::Off, 0.0, 0.08);
        let graded = render(false, false, Grade::Natural, 0.0, 0.08);
        let interior = render(false, false, Grade::Natural, 0.0, 0.11);
        let daylight = render(false, false, Grade::Daylight, 0.0, 0.12);
        let grey = |v: &[u8], x: usize| v[4 * x];
        for ramp in [&previous, &graded, &interior, &daylight] {
            assert_eq!((grey(ramp, 0), grey(ramp, 255)), (0, 255));
            for x in 0..256 {
                let rgb = &ramp[4 * x..4 * x + 3];
                assert!(rgb[0] == rgb[1] && rgb[1] == rgb[2], "neutral colour at {x}");
                if x > 0 {
                    assert!(grey(ramp, x) >= grey(ramp, x - 1), "brightness reversed at {x}");
                }
                if x <= 24 {
                    assert!(grey(ramp, x) >= grey(&previous, x), "shadow detail lost at {x}");
                }
            }
            assert!(ramp.chunks_exact(4).zip(data.chunks_exact(4)).all(|(p, q)| p[3] == q[3]));
        }
        assert!(grey(&interior, 12) > grey(&graded, 12));
        assert!(grey(&daylight, 24) > grey(&graded, 24));
        let probes = |frame: &[u8]| -> [[u8; 3]; PROBES.len()] {
            std::array::from_fn(|i| {
                let at = 4 * (4 * W as usize + i);
                frame[at..at + 3].try_into().unwrap()
            })
        };
        let a = probes(&graded);
        let b = probes(&daylight);
        let range = |v: [u8; 3]| v.into_iter().max().unwrap() - v.into_iter().min().unwrap();
        eprintln!("  Daylight floor {:?}, street {:?}, shadow {:?}", b[0], b[3], b[8]);
        for i in 0..2 {
            assert!(u16::from(range(b[i])) * 4 < u16::from(range(a[i])) * 3);
            assert!(b[i][0] > a[i][0] && b[i][2] < a[i][2], "blue veil");
        }
        assert!(b[2][0] > a[2][0] && b[8][1] > a[8][1], "dark surfaces");
        for i in 3..=4 {
            assert!(b[i][0] < a[i][0] && b[i][2] > a[i][2], "amber highlights");
            assert!(b[i][0] >= b[i][1] && b[i][1] >= b[i][2], "inverted daylight tint");
        }
        assert!(range(b[5]) > range(a[5]), "muted foliage");
        assert!(b[6][0] == 255 && b[6][1] < 20 && b[7][2] > 210 && b[7][0] < 15);
        assert!(b[9][0] >= 240 && b[9][2] <= 254);
        close(&render(false, true, Grade::Daylight, 1.0, 0.12), &data, "daylight HUD");
        close(&render(true, false, Grade::Daylight, 0.0, 0.12), &data, "daylight HDR");
        if let Some(other) = day_system.as_deref() {
            close(&daylight, other, "daylight DXIL versus system compiler");
        }
        day_system = Some(daylight.into_boxed_slice());
        assert!(grey(&graded, 96) < grey(&previous, 96));
        assert!(grey(&graded, 192) > grey(&previous, 192));
        let warm = 4 * (W as usize + 128);
        let cool = 4 * (2 * W as usize + 128);
        assert!(graded[warm] > previous[warm] && graded[warm + 2] < previous[warm + 2]);
        assert!(graded[cool + 2] > previous[cool + 2] && graded[cool + 1] < previous[cool + 1]);
        close(&render(false, true, Grade::Natural, 1.0, 0.11), &data, "separate SDR HUD");
        close(&render(true, false, Grade::Natural, 0.0, 0.11), &data, "HDR passthrough");
        if let Some(other) = from_system.as_deref() {
            close(&graded, other, "DXIL versus system compiler");
        }
        from_system = Some(graded.into_boxed_slice());
        let source = if embedded { "embedded DXIL" } else { "system compiler" };
        eprintln!("  OK   {source}, 256 grey levels, warm/cool colours, shadow detail, HUD and HDR flags");
    }
}

#[test]
#[ignore = "requires a Direct3D 12 graphics queue"]
fn gpu_presentation_ramps_match() {
    check(&Gpu::new(false));
}
