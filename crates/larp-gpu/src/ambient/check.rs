//! Render synthetic albedo, occlusion and FP16 light buffers. The odd size
//! exercises partial thread groups and a padded final row on every dispatch.
use super::*;
use crate::rdna1_check::{Gpu, buffer, copy_location, read, readback, resource, upload};

const W: u32 = 257;
const H: u32 = 145;
type Pixel = [u16; 4];
const BLACK: Pixel = [0, 0, 0, 0x3800];
const LAMP: Pixel = [0x4400, 0x4000, 0x3c00, 0x3800];

#[derive(Clone, Copy)]
enum Scene { Dark, Colored, Point, Capped, Window, BlueRoom, Haze }

fn value(h: u16) -> f32 {
    assert!(h < 0x7c00, "negative or non-finite FP16 channel {h:x}");
    let exp = i32::from(h >> 10);
    let frac = f32::from(h & 1023);
    if exp == 0 { frac * 2f32.powi(-24) } else { (1.0 + frac / 1024.0) * 2f32.powi(exp - 15) }
}

struct Input {
    texture: ID3D12Resource,
    _source: ID3D12Resource,
    copy: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    size: u64,
}

fn input(
    gpu: &Gpu,
    list: &ID3D12GraphicsCommandList,
    format: DXGI_FORMAT,
    output: bool,
    mut pixel: impl FnMut(u32, u32, &mut [u8]),
) -> Input {
    let device = &gpu.device;
    let flags = if output { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(W), Height: H, DepthOrArraySize: 1, MipLevels: 1, Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Flags: flags, ..Default::default()
    };
    let texture = resource(device, D3D12_HEAP_TYPE_DEFAULT, &desc, D3D12_RESOURCE_STATE_COPY_DEST);
    let mut copy = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut size = 0;
    // SAFETY: this texture has one subresource. Retain both resources in Input.
    unsafe {
        device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut copy), None, None, Some(&mut size));
        let bpp = if output { 8 } else { 4 };
        let mut data = vec![0u8; size as usize];
        for y in 0..H {
            for x in 0..W {
                let start = (y * copy.Footprint.RowPitch + x * bpp) as usize;
                pixel(x, y, &mut data[start..start + bpp as usize]);
            }
        }
        let source = upload(device, &data);
        list.CopyTextureRegion(&copy_location(&texture, None), 0, 0, 0, &copy_location(&source, Some(copy)), None);
        let state = if output { D3D12_RESOURCE_STATE_UNORDERED_ACCESS } else { D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE };
        list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_DEST, state)]);
        Input { texture, _source: source, copy, size }
    }
}

fn render(gpu: &Gpu, pass: &Pass, mode: Lighting, scene: Scene, ao: bool) -> Vec<Pixel> {
    let (_alloc, list) = gpu.list();
    let device = &gpu.device;
    let color = input(gpu, &list, DXGI_FORMAT_R16G16B16A16_FLOAT, true, |x, y, dst| {
        let pixel = match scene {
            Scene::Colored if x < W / 4 => LAMP,
            Scene::Colored if x >= 3 * W / 4 => [0x3c00, 0x4000, 0x4400, 0x3800],
            // Linear RGB 1/1024, 1/256, 1/128. Pretend there is weak
            // blue light on a material patch and a black control patch.
            Scene::Haze => [0x1400, 0x1c00, 0x2000, 0x3800],
            Scene::Window if x < W / 4 => LAMP,
            Scene::BlueRoom if x < W / 4 => [0x3c00, 0x4000, 0x4400, 0x3800],
            Scene::Point if (x, y) == (4, 4) => [0x7000, 0x7000, 0x7000, 0x3800],
            _ => BLACK,
        };
        for (bytes, channel) in dst.chunks_exact_mut(2).zip(pixel) {
            bytes.copy_from_slice(&channel.to_le_bytes());
        }
    });
    let albedo = input(gpu, &list, DXGI_FORMAT_R8G8B8A8_UNORM, false, |x, y, dst| {
        if mode == Lighting::Steady && x > W / 2 && y == 5 {
            dst.copy_from_slice(&[165, 100, 60, 128]);
            return;
        }
        dst.fill(if x == W / 2 { 0 } else { 128 });
    });
    let bent = input(gpu, &list, DXGI_FORMAT_R10G10B10A2_UNORM, false, |_, y, dst| {
        let x: u32 = match y { 1 => 512, 2 => 768, _ => 1023 };
        dst.copy_from_slice(&(x | (512 << 10) | (512 << 20)).to_le_bytes());
    });
    let mean = buffer(device, D3D12_HEAP_TYPE_DEFAULT, MEAN_BYTES, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_COMMON);
    let result = readback(device, color.size);
    // SAFETY: descriptors, resources and the allocator live through the fence.
    unsafe {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let page: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind, NumDescriptors: 3, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("check descriptors");
        let strength = match mode { Lighting::Steady => 0.02, Lighting::Daylight => 0.055, _ => 0.04 };
        let mut constants = mode.parameters(strength, (u64::from(W), H), ao);
        if mode == Lighting::Steady && !matches!(scene, Scene::Dark) {
            constants[4] = exposure::steady_floor(1.0).to_bits();
        } else if matches!(scene, Scene::Capped | Scene::Haze) {
            constants[4] = exposure::floor(1.0).to_bits();
        }
        record_pass(device, &list, &page, page.GetCPUDescriptorHandleForHeapStart().ptr,
            page.GetGPUDescriptorHandleForHeapStart(), device.GetDescriptorHandleIncrementSize(kind), pass,
            &color.texture, &albedo.texture, ao.then_some(&bent.texture), &mean, constants, |_, _| {
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(
                        D3D12_RESOURCE_UAV_BARRIER::default()) },
                }]);
            });
        list.ResourceBarrier(&[transition(&color.texture, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyTextureRegion(&copy_location(&result, Some(color.copy)), 0, 0, 0, &copy_location(&color.texture, None), None);
        gpu.submit(&list);
    }
    let bytes = read(&result);
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        let at = (y * color.copy.Footprint.RowPitch) as usize;
        for rgba in bytes[at..at + W as usize * 8].chunks_exact(8) {
            let p: Pixel = std::array::from_fn(|i| u16::from_le_bytes([rgba[i * 2], rgba[i * 2 + 1]]));
            assert_eq!(p[3], BLACK[3], "alpha changed");
            assert!(p[..3].iter().all(|&c| c < 0x7c00), "bad light sample");
            pixels.push(p);
        }
    }
    pixels
}

#[path = "check_material.rs"]
mod relight;

pub(crate) fn check(gpu: &Gpu) {
    relight::check(gpu);
    let pass = Pass::new(&gpu.device).expect("lighting pipeline and FP16 typed load/store");
    let system = Pass::with_shaders(&gpu.device, false).expect("system lighting pipeline");
    let before = render(gpu, &pass, Lighting::Previous, Scene::Dark, false);
    assert!(before.iter().all(|&p| p == BLACK));
    let natural = render(gpu, &pass, Lighting::Natural, Scene::Dark, false);
    let indoor = render(gpu, &pass, Lighting::Interior, Scene::Dark, true);
    let fallback = render(gpu, &system, Lighting::Natural, Scene::Dark, false);
    for (a, b) in natural.iter().zip(fallback) {
        assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1), "compiler fallback lost dark detail");
    }
    let floor = |p: Pixel| value(p[0]) * 64.0 / (128.0f32 / 255.0).powi(2);
    for (frame, expected) in [(&natural, 0.08), (&indoor, 0.15)] {
        assert_eq!(frame[(W / 2) as usize], BLACK, "black material became grey");
        for &pixel in [frame[0], *frame.last().unwrap()].iter() {
            assert_eq!(pixel[0], pixel[1]);
            assert_eq!(pixel[1], pixel[2]);
            assert!((floor(pixel) - expected).abs() < 0.001, "floor was {}", floor(pixel));
        }
    }
    assert!(floor(indoor[W as usize]) < 0.001, "occluded material should remain dark");
    eprintln!("  OK   neutral minimum at 6 EV, natural {:.4}, interior {:.4}", floor(natural[0]), floor(indoor[0]));
    let day = render(gpu, &pass, Lighting::Daylight, Scene::Dark, true);
    let other = render(gpu, &system, Lighting::Daylight, Scene::Dark, true);
    for (a, b) in day.iter().zip(other) {
        assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1), "daylight compiler mismatch");
    }
    let capped = render(gpu, &pass, Lighting::Daylight, Scene::Capped, true);
    assert!((floor(capped[0]) / 8.0 - floor(day[0])).abs() < 0.001, "3 EV visible minimum");
    assert_eq!(capped[(W / 2) as usize], BLACK, "capped black");
    assert_eq!(capped.last(), capped.first());
    let mid = (W * 2) as usize;
    assert!((floor(day[0]) - 0.14).abs() < 0.001);
    assert!(floor(day[W as usize]) < 0.001, "contact shadow lost");
    assert_eq!(day[(W / 2) as usize], BLACK);
    assert!(floor(day[mid]) > floor(indoor[mid]) * 1.7 && day[mid][0] < day[0][0]);
    assert_eq!(day.last(), day.first(), "partial quad lost");
    let lit = render(gpu, &pass, Lighting::Daylight, Scene::Colored, true);
    assert_eq!(lit[0], LAMP);
    assert_eq!(lit[(W / 2) as usize], BLACK);
    assert!(lit[(W / 4) as usize][0] > lit[(W / 4) as usize][2]);
    assert!(lit[(3 * W / 4 - 1) as usize][2] > lit[(3 * W / 4 - 1) as usize][0]);
    eprintln!("  OK   daylight, partial occlusion {:.4} -> {:.4}, black, lamp and odd edges", floor(indoor[mid]), floor(day[mid]));
    let steady = render(gpu, &pass, Lighting::Steady, Scene::Capped, true);
    let open = render(gpu, &pass, Lighting::Steady, Scene::Dark, true);
    let compiler = render(gpu, &system, Lighting::Steady, Scene::Capped, true);
    assert!((floor(open[0]) - 0.14).abs() < 0.001);
    assert!((floor(steady[0]) / 16.0 - 0.14).abs() < 0.001);
    assert_eq!(steady[0], *steady.last().unwrap(), "odd edges");
    assert_eq!(steady[(W / 2) as usize], BLACK, "black material lifted");
    assert!(floor(steady[W as usize]) < 0.001, "contact shadow lost");
    assert!(value(steady[mid][0]) > value(steady[0][0]) * 0.75);
    let skin = steady[(6 * W - 1) as usize];
    assert!(skin[0] > skin[1] && skin[1] > skin[2] && skin[2] > 0, "material colour lost");
    for (a, b) in steady.iter().zip(compiler) {
        assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1), "steady compiler mismatch");
    }
    let no_ao = render(gpu, &pass, Lighting::Steady, Scene::Capped, false);
    assert!((value(no_ao[0][0]) / value(steady[0][0]) - 0.9).abs() < 0.002);
    let window = render(gpu, &pass, Lighting::Steady, Scene::Window, true);
    assert_eq!(window[0], LAMP);
    let dark = (3 * W / 4) as usize;
    let ratio = value(window[dark][0]) / value(steady[dark][0]);
    assert!((1.0..1.35).contains(&ratio), "window changed a dark wall by {ratio}x");
    let blue = render(gpu, &pass, Lighting::Steady, Scene::BlueRoom, true);
    assert_eq!(blue[dark][0], blue[dark][1]);
    assert_eq!(blue[dark][2], blue[dark][1], "window hue leaked onto a neutral surface");
    let old_haze = render(gpu, &pass, Lighting::Daylight, Scene::Haze, true);
    let new_haze = render(gpu, &pass, Lighting::Steady, Scene::Haze, true);
    let control = (W / 2) as usize;
    let contrast = |frame: &[Pixel], gain: f32| {
        let blue = gain * value(frame[control][2]);
        let detail = gain * (value(frame[0][1]) - value(frame[control][1]));
        (blue, detail)
    };
    // Compare only the exposure-ceiling case. These are linear readbacks
    // multiplied by the shader's maximum gain, before any tone curve.
    let (before_blue, before_detail) = contrast(&old_haze, 8.0);
    let (after_blue, after_detail) = contrast(&new_haze, 4.0);
    assert_eq!(new_haze[control], old_haze[control]);
    assert_eq!(after_blue, before_blue * 0.5);
    assert!(after_detail >= before_detail && before_detail > 0.0);
    eprintln!("  OK   at exposure caps, simulated blue {:.4} -> {:.4}, material contrast {:.4} -> {:.4}",
        before_blue, after_blue, before_detail, after_detail);
    let speck = render(gpu, &pass, Lighting::Steady, Scene::Point, true);
    assert!(speck[dark][0].abs_diff(steady[dark][0]) <= 3, "single-pixel flash affected room");
    for _ in 0..3 {
        let repeated = render(gpu, &pass, Lighting::Steady, Scene::Capped, true);
        assert!(repeated == steady, "a repeated dark room changed");
        let other = render(gpu, &pass, Lighting::Steady, Scene::Window, true);
        assert!(other == window, "window response drifted");
    }
    eprintln!("  OK   steady light, neutral shadows, repeated frames, bright window {ratio:.3}x, no AO and both compilers");
    let room = render(gpu, &pass, Lighting::Natural, Scene::Colored, true);
    let at = |x: u32| room[(W * (H / 2) + x) as usize];
    assert_eq!(at(0), LAMP, "highlight changed");
    assert_eq!(at(W / 2), BLACK);
    let warm = at(W / 4);
    let cool = at(3 * W / 4 - 1);
    assert!(warm[0] > warm[2] && cool[2] > cool[0], "local lighting lost its colour variation");
    eprintln!("  OK   dark materials, ambient occlusion, alpha, local colour and protected highlights");
    let pulse = render(gpu, &pass, Lighting::Natural, Scene::Point, false);
    assert_eq!(pulse[(4 * W + 4) as usize][0], 0x7000);
    assert_eq!(pulse.last(), natural.last(), "a single bright point changed a dark distant corner");
    eprintln!("  OK   bright outlier and odd-size screen edges");
}

#[test]
#[ignore = "requires Direct3D 12 with typed FP16 UAVs"]
fn gpu_material_and_light_readbacks() {
    check(&Gpu::new(false));
}
