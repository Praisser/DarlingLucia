//! Zero-blur raw pass-through for `Raw (No Denoise)` and `Beer RR` pre-spatial bypass.
//! Copies the pre-denoised noisy RT buffer into the pass's target UAV (or skips
//! the title spatial filter in-place) with valid D3D12 Enhanced Barriers.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use super::ALL_SUBRESOURCES;
use crate::barriers::{ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, around, record_textures};
use crate::host::HostList;

fn same_copy_family(a: DXGI_FORMAT, b: DXGI_FORMAT) -> bool {
    a == b
        || matches!((a.0, b.0), (9, 10) | (10, 9) | (1, 2) | (2, 1) | (23, 24) | (24, 23) | (27, 28) | (28, 27))
}

pub(crate) fn record_passthrough(
    list: &HostList,
    noisy: &ID3D12Resource,
    noisy_layout: u32,
    target: &ID3D12Resource,
    target_layout: u32,
) -> Result<(), String> {
    if noisy.as_raw() == target.as_raw() {
        return Ok(());
    }
    // SAFETY: live D3D12 resources held by caller.
    let nd = unsafe { noisy.GetDesc() };
    let td = unsafe { target.GetDesc() };
    if nd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || td.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || nd.Width != td.Width
        || nd.Height != td.Height
        || nd.SampleDesc.Count != 1
        || td.SampleDesc.Count != 1
        || !same_copy_family(nd.Format, td.Format)
    {
        return Err(format!(
            "raw passthrough: incompatible noisy ({:?} {}x{}) vs target ({:?} {}x{})",
            nd.Format, nd.Width, nd.Height, td.Format, td.Width, td.Height
        ));
    }

    list.keep(noisy);
    list.keep(target);

    let raw = list.raw();
    let [se, sl] = around(noisy, ALL_SUBRESOURCES, noisy_layout, ACCESS_COPY_SOURCE);
    let [de, dl] = around(target, ALL_SUBRESOURCES, target_layout, ACCESS_COPY_DEST);
    record_textures(&raw, &[se, de]);
    // SAFETY: compatible 2D textures transitioned into COPY_SOURCE / COPY_DEST.
    unsafe { raw.CopyResource(target, noisy); }
    record_textures(&raw, &[sl, dl]);
    Ok(())
}
