//! A count of *recorded* passes cannot tell us whether a matching material
//! actually reached the GPU. Read flags for 144 points every 16th tick. The
//! readback is inspected on normal list retirement. No extra fence or wait,
//! no title image copied to the CPU, no coordinates or colours in the log.

use super::*;
use crate::host::{Host, transition};
use crate::hostmem::Pool;

const NX: u32 = 16;
const NY: u32 = 9;
const PITCH: u32 = 256;
pub(in crate::ambient) const BYTES: u64 = (PITCH * NY) as u64;
static CHECKS: Count = Count::new();
static PAIRED: Count = Count::new();
static LIT: Count = Count::new();
static HAZE_CHECKS: Count = Count::new();
static THINNED: Count = Count::new();

pub(super) fn report() {
    if CHECKS.get() + HAZE_CHECKS.get() > 0 {
        tracing::info!(
            light_points = CHECKS.get(),
            paired = PAIRED.get(),
            lit = LIT.get(),
            scatter_points = HAZE_CHECKS.get(),
            reduced = THINNED.get(),
            "RDNA 1 lighting GPU samples"
        );
    }
}

pub(in crate::ambient) fn wanted([w, h]: [u32; 2], tag: u32) -> bool {
    w >= NX && h >= NY && tag.is_multiple_of(16)
}

struct Pending {
    data: ID3D12Resource,
    tag: u32,
    scatter: bool,
}

pub(super) fn record(
    host: &Host,
    list: &HostList,
    work: &ID3D12Resource,
    width: u32,
    tag: u32,
    scatter: bool,
) {
    let Some(data) = host.read_back_buffer(Pool::Bind, BYTES) else {
        return;
    };
    // SAFETY: this list pins the work texture. Pending holds the readback
    // through completion and the work image rests in UAV state.
    unsafe {
        copy(&list.list, work, &data, width);
    }
    list.hold(Box::new(Pending { data, tag, scatter }));
}

pub(in crate::ambient) unsafe fn copy(
    list: &ID3D12GraphicsCommandList,
    work: &ID3D12Resource,
    data: &ID3D12Resource,
    width: u32,
) {
    let area = D3D12_BOX {
        left: width * 2,
        top: 0,
        front: 0,
        right: width * 2 + NX,
        bottom: NY,
        back: 1,
    };
    // SAFETY: the command borrows both resources. Only the 16x9 flag
    // rectangle at the right of the work image is copied.
    unsafe {
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(work),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(data),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32_UINT,
                        Width: NX,
                        Height: NY,
                        Depth: 1,
                        RowPitch: PITCH,
                    },
                },
            },
        };
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let read = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list.ResourceBarrier(&[transition(work, uav, read)]);
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, Some(&area));
        list.ResourceBarrier(&[transition(work, read, uav)]);
    }
}

pub(in crate::ambient) fn counts(data: &ID3D12Resource, tag: u32) -> Option<(u64, u64)> {
    let mut valid = true;
    let mut paired = 0;
    let mut changed = 0;
    // SAFETY: callers only read after list completion. Skip mismatched
    // stamps, e.g. when an unsubmitted recording was discarded. Do not
    // read the uninitialised row padding.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        data.Map(
            0,
            Some(&D3D12_RANGE {
                Begin: 0,
                End: BYTES as usize,
            }),
            Some(&mut ptr),
        )
        .ok()?;
        for y in 0..NY {
            for x in 0..NX {
                let word = ptr
                    .cast::<u32>()
                    .add((y * (PITCH / 4) + x) as usize)
                    .read_unaligned();
                valid &= word & !3 == tag << 2;
                paired += u64::from(word & 1);
                changed += u64::from((word >> 1) & 1);
            }
        }
        data.Unmap(0, Some(&D3D12_RANGE::default()));
    }
    valid.then_some((paired, changed))
}

impl Drop for Pending {
    fn drop(&mut self) {
        let Some((paired, changed)) = counts(&self.data, self.tag) else {
            return;
        };
        if self.scatter {
            HAZE_CHECKS.add_many(u64::from(NX * NY));
            THINNED.add_many(changed);
        } else {
            CHECKS.add_many(u64::from(NX * NY));
            PAIRED.add_many(paired);
            LIT.add_many(changed);
        }
    }
}
