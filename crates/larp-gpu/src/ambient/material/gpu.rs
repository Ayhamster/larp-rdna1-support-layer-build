//! Private compute pipeline for the single-use material image. Keep the
//! entire descriptor block for each dispatch alive with its command list.
use super::*;
use windows::core::Result;

pub(in crate::ambient) const VIEWS: u32 = 4;
const PARAMS: u32 = 6;

pub(in crate::ambient) struct Pass {
    root: ID3D12RootSignature,
    shader: ID3D12PipelineState,
}

#[derive(Clone, Copy)]
pub(in crate::ambient) enum Step<'a> {
    Capture(&'a ID3D12Resource, Option<&'a ID3D12Resource>),
    Light(&'a ID3D12Resource, f32),
    Before(&'a ID3D12Resource),
    After(&'a ID3D12Resource),
}

pub(in crate::ambient) fn scratch(
    device: &ID3D12Device,
    size: [u32; 2],
) -> Result<Arc<HostTexture>> {
    let [w, h] = size;
    // Two R32_UINT values per pixel. No optional 2-channel UAV load is needed.
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(w) * 2 + 16,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R32_UINT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let mut resource = None;
    let state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    // SAFETY: live device and descriptors, committed default heap. Do not
    // request uninitialised memory. The frame tags must initially be zero.
    unsafe {
        device.CreateCommittedResource(
            &props,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            state,
            None,
            &mut resource,
        )?;
    }
    Ok(Arc::new(HostTexture::own(
        resource.ok_or_else(windows::core::Error::empty)?,
        state.0 as u32,
    )))
}

impl Pass {
    pub(super) fn get(device: &ID3D12Device) -> Option<&'static Self> {
        static PASS: OnceLock<Option<Pass>> = OnceLock::new();
        PASS.get_or_init(|| {
            Self::new(device, true)
                .map_err(|error| {
                    tracing::warn!(%error, "RDNA 1 Relight: private pass unavailable");
                })
                .ok()
        })
        .as_ref()
    }

    pub(in crate::ambient) fn new(device: &ID3D12Device, embedded: bool) -> Result<Self> {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ..Default::default()
        };
        // SAFETY: the output matches the feature being queried.
        unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                size_of_val(&support) as u32,
            )?;
        }
        if !support
            .Support2
            .contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD | D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE)
        {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_NOTIMPL,
                "FP16 scene UAV load/store",
            ));
        }
        let ranges = [
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 2,
                ..Default::default()
            },
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: 2,
                OffsetInDescriptorsFromTableStart: 2,
                ..Default::default()
            },
        ];
        let params = [
            crate::host::root_param_constants(0, PARAMS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 2,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        // SAFETY: ranges and params live through serialization. The blob
        // stays alive until the root signature has been created.
        let root: ID3D12RootSignature = unsafe {
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            device.CreateRootSignature(
                0,
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()),
            )?
        };
        let dxil: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ambient-material.dxil"));
        let shader = crate::host::internal_compute(
            device,
            &root,
            "RDNA 1 material lighting",
            if embedded { dxil } else { &[] },
            include_str!("../../../shaders/ambient-material.hlsl"),
        )?;
        Ok(Self { root, shader })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::ambient) unsafe fn dispatch(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        heap: &ID3D12DescriptorHeap,
        start: usize,
        gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
        stride: u32,
        size: [u32; 2],
        tag: u32,
        work: &ID3D12Resource,
        step: Step<'_>,
    ) {
        let cpu = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start + (i * stride) as usize,
        };
        let srv = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MipLevels: 1,
                    ..Default::default()
                },
            },
        };
        let uav = |format| D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_UAV::default(),
            },
        };
        let (op, colour, cones, scene, floor) = match step {
            Step::Capture(c, b) => (0, Some(c), b, None, 0.0),
            Step::Light(s, f) => (1, None, None, Some(s), f),
            Step::Before(s) => (2, None, None, Some(s), 0.0),
            Step::After(s) => (3, None, None, Some(s), 0.0),
        };
        let [w, h] = size;
        let constants = [w, h, op, tag, floor.to_bits(), u32::from(cones.is_some())];
        // SAFETY: caller holds all resources and four unique descriptors
        // through the GPU fence. Unused views are typed null descriptors.
        unsafe {
            device.CreateShaderResourceView(colour, Some(&srv(DXGI_FORMAT_R8G8B8A8_UNORM)), cpu(0));
            device.CreateShaderResourceView(
                cones,
                Some(&srv(DXGI_FORMAT_R10G10B10A2_UNORM)),
                cpu(1),
            );
            device.CreateUnorderedAccessView(
                scene,
                None::<&ID3D12Resource>,
                Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)),
                cpu(2),
            );
            device.CreateUnorderedAccessView(
                work,
                None::<&ID3D12Resource>,
                Some(&uav(DXGI_FORMAT_R32_UINT)),
                cpu(3),
            );
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetComputeRoot32BitConstants(0, PARAMS, constants.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, gpu);
            list.SetPipelineState(&self.shader);
            list.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
        }
    }
}
