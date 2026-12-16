//! Record the consumer first, then submit the gather before it. The
//! consumer must not require any of the original gather resources.
use super::*;
use crate::ambient::material::gpu::{Pass, Step, VIEWS, scratch};
use crate::ambient::material::samples;

fn run_step(
    gpu: &Gpu,
    pass: &Pass,
    list: &ID3D12GraphicsCommandList,
    work: &ID3D12Resource,
    tag: u32,
    step: Step<'_>,
) -> ID3D12DescriptorHeap {
    // SAFETY: each step gets an independent descriptor block. Caller
    // retains it and all views until its command list has completed.
    unsafe {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let page: ID3D12DescriptorHeap = gpu
            .device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .expect("material descriptors");
        pass.dispatch(
            &gpu.device,
            list,
            &page,
            page.GetCPUDescriptorHandleForHeapStart().ptr,
            page.GetGPUDescriptorHandleForHeapStart(),
            gpu.device.GetDescriptorHandleIncrementSize(kind),
            [W, H],
            tag,
            work,
            step,
        );
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
            },
        }]);
        page
    }
}

fn capture(gpu: &Gpu, pass: &Pass, work: &ID3D12Resource, tag: u32, warm: bool, ao: bool) {
    let (_a, list) = gpu.list();
    let colour = input(
        gpu,
        &list,
        DXGI_FORMAT_R8G8B8A8_TYPELESS,
        false,
        |x, y, dst| {
            if x == W / 2 {
                dst.fill(0);
            } else if y == 4 {
                dst.copy_from_slice(if warm {
                    &[164, 104, 60, 255]
                } else {
                    &[60, 104, 164, 255]
                });
            } else {
                dst.fill(128);
            }
        },
    );
    let cones = input(
        gpu,
        &list,
        DXGI_FORMAT_R10G10B10A2_UNORM,
        false,
        |_, y, dst| {
            let x: u32 = match y {
                1 => 512,
                2 => 768,
                _ => 1023,
            };
            dst.copy_from_slice(&(x | (512 << 10) | (512 << 20)).to_le_bytes());
        },
    );
    let _views = run_step(
        gpu,
        pass,
        &list,
        work,
        tag,
        Step::Capture(&colour.texture, ao.then_some(&cones.texture)),
    );
    gpu.submit(&list);
}

fn light(
    gpu: &Gpu,
    pass: &Pass,
    work: &ID3D12Resource,
    tag: u32,
    window: bool,
    before: impl FnOnce(),
) -> Vec<Pixel> {
    let (_a, list) = gpu.list();
    let colour = input(
        gpu,
        &list,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        true,
        |x, _, dst| {
            let sample = if window && x < W / 4 { LAMP } else { BLACK };
            for (b, c) in dst.chunks_exact_mut(2).zip(sample) {
                b.copy_from_slice(&c.to_le_bytes());
            }
        },
    );
    let _views = run_step(
        gpu,
        pass,
        &list,
        work,
        tag,
        Step::Light(&colour.texture, 0.22 / 4.0),
    );
    let meter = samples::wanted([W, H], tag).then(|| {
        let data = readback(&gpu.device, samples::BYTES);
        // SAFETY: submitted and completed by finish below.
        unsafe {
            samples::copy(&list, work, &data, W);
        }
        data
    });
    before();
    let image = finish(gpu, &list, &colour);
    if let Some(data) = meter {
        let (paired, lit) = samples::counts(&data, tag).expect("sample tag did not reach GPU");
        assert!(samples::counts(&data, tag + 1).is_none());
        if image.iter().all(|&p| p == BLACK) {
            assert_eq!((paired, lit), (0, 0));
        } else {
            assert_eq!(paired, 144);
            assert!(lit > 0);
        }
    }
    image
}

fn finish(gpu: &Gpu, list: &ID3D12GraphicsCommandList, colour: &Input) -> Vec<Pixel> {
    let result = readback(&gpu.device, colour.size);
    // SAFETY: live FP16 image in UAV state. The result buffer matches its footprint.
    unsafe {
        list.ResourceBarrier(&[transition(
            &colour.texture,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyTextureRegion(
            &copy_location(&result, Some(colour.copy)),
            0,
            0,
            0,
            &copy_location(&colour.texture, None),
            None,
        );
        gpu.submit(list);
    }
    let bytes = read(&result);
    let mut out = Vec::new();
    for y in 0..H {
        let start = (y * colour.copy.Footprint.RowPitch) as usize;
        for b in bytes[start..start + W as usize * 8].chunks_exact(8) {
            let p: Pixel = std::array::from_fn(|i| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]));
            assert_eq!(p[3], BLACK[3]);
            assert!(p[..3].iter().all(|&c| c < 0x7c00));
            out.push(p);
        }
    }
    out
}

fn scattering(gpu: &Gpu, pass: &Pass) {
    const BLUE: Pixel = [0x1400, 0x1c00, 0x2000, 0x3800];
    const WARM: Pixel = [0x2000, 0x1c00, 0x1400, 0x3800];
    const GREY: Pixel = [0x2000, 0x2000, 0x2000, 0x3800];
    const LIT: Pixel = [0x3400, 0x3400, 0x3400, 0x3800];
    let before = [BLACK, BLUE, BLACK, BLACK, LIT, WARM, BLUE, BLACK];
    let after = [
        BLUE,
        BLUE,
        WARM,
        GREY,
        [0x3400, 0x3400, 0x3600, 0x3800],
        BLUE,
        BLACK,
        LAMP,
    ];
    let (_a, list) = gpu.list();
    let work = scratch(&gpu.device, [W, H]).expect("scatter scratch");
    let make = |pixels: [Pixel; 8]| {
        input(
            gpu,
            &list,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            true,
            |x, _, dst| {
                for (b, c) in dst.chunks_exact_mut(2).zip(pixels[(x % 8) as usize]) {
                    b.copy_from_slice(&c.to_le_bytes());
                }
            },
        )
    };
    let orig = make(before);
    let result = make(after);
    let _pre = run_step(
        gpu,
        pass,
        &list,
        &work.texture,
        48,
        Step::Before(&orig.texture),
    );
    // Model an in-place title pass. Dark, bright, previously blue, newly
    // blue, unchanged, warm and neutral pixels share the same image.
    // SAFETY: both resources have identical dimensions and format.
    unsafe {
        list.ResourceBarrier(&[
            transition(
                &orig.texture,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_DEST,
            ),
            transition(
                &result.texture,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            ),
        ]);
        list.CopyResource(&orig.texture, &result.texture);
        list.ResourceBarrier(&[transition(
            &orig.texture,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
    }
    let _post = run_step(
        gpu,
        pass,
        &list,
        &work.texture,
        48,
        Step::After(&orig.texture),
    );
    let data = readback(&gpu.device, samples::BYTES);
    // SAFETY: completed before the mapping below.
    unsafe {
        samples::copy(&list, &work.texture, &data, W);
    }
    let out = finish(gpu, &list, &orig);
    assert_eq!(samples::counts(&data, 48), Some((0, 144)));
    for (i, &p) in out.iter().enumerate() {
        match (i % W as usize) % 8 {
            0 => {
                for channel in 0..3 {
                    assert!(
                        (value(p[channel]) / value(BLUE[channel]) - 0.24).abs() < 0.001,
                        "added haze not reduced"
                    );
                }
            }
            5 => {
                assert_eq!(p[0], BLUE[0], "a negative delta was undone");
                assert!(p[2] > WARM[2] && p[2] < BLUE[2]);
            }
            x => assert_eq!(p, after[x], "unrelated light or material changed"),
        }
    }
    eprintln!(
        "  OK   synthetic scattering, blue addition {:.6} -> {:.6}, existing blue, neutral fog, lit areas and warm light unchanged",
        value(BLUE[2]),
        value(out[0][2])
    );
}

pub(super) fn check(gpu: &Gpu) {
    let mut baseline: Option<Vec<Pixel>> = None;
    for embedded in [true, false] {
        let pass = Pass::new(&gpu.device, embedded).expect("material pass");
        scattering(gpu, &pass);
        let image = scratch(&gpu.device, [W, H]).expect("material scratch");
        let work = &image.texture;
        let dark = |pixels: Vec<Pixel>| {
            assert!(
                pixels.iter().all(|&p| p == BLACK),
                "absent or stale material was used"
            )
        };
        dark(light(gpu, &pass, work, 1, false, || {}));
        let render = |stamp, window, warm, ao| {
            light(gpu, &pass, work, stamp, window, || {
                capture(gpu, &pass, work, stamp, warm, ao)
            })
        };
        let a = render(20, false, true, true);
        dark(light(gpu, &pass, work, 20, false, || {}));
        dark(light(gpu, &pass, work, 30, false, || {
            capture(gpu, &pass, work, 28, true, true)
        }));
        let next = light(gpu, &pass, work, 31, false, || {
            capture(gpu, &pass, work, 30, true, true)
        });
        assert!(a == next, "a present between lists dropped lighting");
        assert_eq!(a[W as usize], BLACK, "contact shadow");
        assert_eq!(a[(W / 2) as usize], BLACK, "black surface");
        assert!(a[(W * 2) as usize][0] > 0 && a[(W * 2) as usize][0] < a[0][0]);
        assert_eq!(a[0], *a.last().unwrap(), "last odd pixel");
        let expected = (128.0f32 / 255.0).powi(2) * 0.22 / 4.0;
        assert!((value(a[0][0]) - expected).abs() < 0.00002);
        let pixel = (W * 4 + W - 1) as usize;
        let b = render(32, false, false, true);
        assert!(
            a[pixel][0] > a[pixel][2] && b[pixel][0] < b[pixel][2],
            "colour failed to follow current input"
        );
        dark(light(gpu, &pass, work, 32, false, || {}));
        let no_ao = render(33, false, true, false);
        assert!(no_ao[0][0] > 0 && no_ao[0] == no_ao[W as usize]);
        for tag in 34..42 {
            let window = tag % 2 == 0;
            let y = render(tag, window, true, true);
            for (i, &p) in y.iter().enumerate() {
                if window && (i as u32 % W) < W / 4 {
                    assert_eq!(p, LAMP);
                } else {
                    assert_eq!(p, a[i], "window changed stationary surface at {i}");
                }
            }
        }
        if let Some(base) = baseline.as_ref() {
            for (p, q) in base.iter().zip(&a) {
                assert!(
                    p.iter().zip(q).all(|(x, y)| x.abs_diff(*y) <= 1),
                    "material compiler mismatch"
                );
            }
        }
        baseline = Some(a);
    }
    eprintln!(
        "  OK   Relight single-use material, GPU sample flags, reversed recording, stale rejection, changing colour, 8 window toggles, both compilers"
    );
}
