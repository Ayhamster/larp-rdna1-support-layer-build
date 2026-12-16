//! Off-screen Direct3D checks with synthetic data. No title, driver hacks,
//! proprietary captures, settings or game cache needed.

use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter3, IDXGIFactory4};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// Exercise the actual compute programs and compare GPU output to known values.
pub fn run(debug: bool) {
    eprintln!("RDNA 1 Direct3D 12 checks");
    eprintln!("CPU texture decoding, 64 KiB samples");
    let tables = larp_formats::bcpack::Tables::adaptive().expect("texture decoder tables");
    tables.tune(|bc, scalar, simd, fast| {
        let name = if fast { "accelerated" } else { "reference" };
        eprintln!("  BC{bc}  reference {} us, accelerated {} us, selected {name}", scalar / 1000, simd / 1000);
    });
    let gpu = Gpu::new(debug);
    eprintln!("Texture layout and overlapping copy order");
    crate::detile_gpu::check(&gpu);
    eprintln!("Material lighting, exposure floor and edge pixels");
    crate::ambient::check(&gpu);
    eprintln!("Presentation, colour separation, shadows and HUD");
    crate::planes::check(&gpu);
    eprintln!("Mesh dispatch, draw arguments, slot maps and region allocation");
    crate::mesh_emu::check(&gpu);
    eprintln!("All GPU readback checks passed.");
}

pub(crate) struct Gpu {
    pub device: ID3D12Device,
    pub queue: ID3D12CommandQueue,
    messages: Option<ID3D12InfoQueue>,
}

impl Gpu {
    pub fn new(debug: bool) -> Self {
        // SAFETY: the optional debugging interface is enabled once, before
        // creating the standalone checker's first device. Unit tests leave it off.
        unsafe {
            if debug {
                let mut layer: Option<ID3D12Debug> = None;
                if D3D12GetDebugInterface(&mut layer).is_ok() && let Some(layer) = layer {
                    layer.EnableDebugLayer();
                } else {
                    eprintln!("Debug layer unavailable. Running readback checks.");
                }
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("D3D12 device");
            let device = device.expect("D3D12 device");
            if let Ok(desc) = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter3>(device.GetAdapterLuid()))
                .and_then(|adapter| adapter.GetDesc1())
            {
                let len = desc.Description.iter().position(|&x| x == 0).unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..len]);
                eprintln!("Adapter {name}  {:04x}:{:04x}  {} MiB", desc.VendorId, desc.DeviceId, desc.DedicatedVideoMemory >> 20);
                if desc.VendorId != 0x1002 || desc.DeviceId != 0x731f {
                    eprintln!("The default adapter is not a Navi 10. These results apply to the listed device.");
                }
            }
            let messages = if debug { device.cast::<ID3D12InfoQueue>().ok() } else { None };
            if let Some(queue) = &messages {
                queue.ClearStoredMessages();
                eprintln!("D3D12 debug messages enabled.");
            }
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
            }).expect("queue");
            Self { device, queue, messages }
        }
    }

    pub fn list(&self) -> (ID3D12CommandAllocator, ID3D12GraphicsCommandList) {
        // SAFETY: each list has a fresh allocator retained through submission.
        unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let alloc = self.device.CreateCommandAllocator(kind).expect("allocator");
            let list = self.device.CreateCommandList(0, kind, &alloc, None).expect("list");
            (alloc, list)
        }
    }

    /// Close, submit, wait, and surface any debug-layer error before reading.
    pub fn submit(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the caller retains the allocator and all resources through return.
        unsafe {
            list.Close().expect("close command list");
            self.queue.ExecuteCommandLists(&[Some(list.cast().expect("command list interface"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
            let event = CreateEventW(None, false, false, None).expect("event");
            self.queue.Signal(&fence, 1).expect("signal");
            fence.SetEventOnCompletion(1, event).expect("fence event");
            let result = WaitForSingleObject(event, 30_000);
            let _ = CloseHandle(event);
            assert_eq!(result, WAIT_OBJECT_0, "GPU timeout");
            assert_eq!(fence.GetCompletedValue(), 1, "GPU device lost");
            let Some(messages) = &self.messages else { return };
            let mut errors = Vec::new();
            for i in 0..messages.GetNumStoredMessages() {
                let mut size = 0;
                if messages.GetMessage(i, None, &mut size).is_err() || size == 0 { continue; }
                let mut storage = vec![0u64; size.div_ceil(8)];
                let message = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if messages.GetMessage(i, Some(message), &mut size).is_ok()
                    && (*message).Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0
                {
                    let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                    errors.push(String::from_utf8_lossy(text).into_owned());
                }
            }
            messages.ClearStoredMessages();
            assert!(errors.is_empty(), "D3D12 debug errors {errors:?}");
        }
    }
}

pub(crate) fn upload(device: &ID3D12Device, bytes: &[u8]) -> ID3D12Resource {
    let raw = buffer(device, D3D12_HEAP_TYPE_UPLOAD, bytes.len() as u64, D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ);
    // SAFETY: the upload is exactly bytes.len() bytes, and is not yet submitted.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        raw.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr)).expect("map upload");
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        raw.Unmap(0, None);
    }
    raw
}

pub(crate) fn readback(device: &ID3D12Device, size: u64) -> ID3D12Resource {
    buffer(device, D3D12_HEAP_TYPE_READBACK, size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)
}

pub(crate) fn read(buffer: &ID3D12Resource) -> Vec<u8> {
    // SAFETY: only called on a completed readback buffer. The Vec owns a copy.
    unsafe {
        let desc = buffer.GetDesc();
        assert_eq!(desc.Dimension, D3D12_RESOURCE_DIMENSION_BUFFER);
        let mut ptr = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut ptr)).expect("map readback");
        let copy = std::slice::from_raw_parts(ptr.cast::<u8>(), desc.Width as usize).to_vec();
        buffer.Unmap(0, Some(&D3D12_RANGE::default()));
        copy
    }
}
pub(crate) fn resource(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        ..Default::default()
    };
    let mut out = None;
    // SAFETY: heap and resource descriptions are valid and out holds the returned COM pointer.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            desc,
            state,
            None,
            &mut out,
        )
    }
    .expect("resource");
    out.expect("created resource")
}

pub(crate) fn buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    size: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    resource(device, heap_type, &desc, state)
}

pub(crate) fn copy_location(
    resource: &ID3D12Resource,
    footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
) -> D3D12_TEXTURE_COPY_LOCATION {
    let (kind, location) = match footprint {
        Some(footprint) => (
            D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        ),
        None => (
            D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        ),
    };
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: the union borrows this live COM resource through command recording.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: kind,
        Anonymous: location,
    }
}
