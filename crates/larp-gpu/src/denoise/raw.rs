//! Zero-blur raw pass-through for `Raw (No Denoise)` and `Beer RR` pre-spatial bypass.
//! Copies the pre-denoised noisy RT buffer into the pass's target UAV (or skips
//! the title spatial filter in-place) with valid D3D12 Enhanced Barriers.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use super::{
    ALL_SUBRESOURCES, DescriptorRing, Pipeline, can_uav_color_target, safe_color_srv_format,
    srv_2d_desc, uav_2d_desc,
};
use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, around,
    record_textures,
};
use crate::host::HostList;

const COPY_HLSL: &str = r#"
#define RS "RootFlags(0), RootConstants(num32BitConstants=2, b0), DescriptorTable(SRV(t0, numDescriptors=1), UAV(u0, numDescriptors=1))"
cbuffer Params : register(b0) {
    uint width;
    uint height;
};
Texture2D<float4> src_in : register(t0);
RWTexture2D<float4> dst_out : register(u0);

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    dst_out[id.xy] = src_in.Load(int3(id.xy, 0));
}
"#;

fn copy_pipeline(device: &ID3D12Device) -> Result<&'static Pipeline, String> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let code = crate::host::compile(COPY_HLSL, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("raw passthrough HLSL compile: {e}"))?;
        unsafe {
            let root: ID3D12RootSignature = device
                .CreateRootSignature(0, &code)
                .map_err(|e| format!("raw passthrough CreateRootSignature: {e}"))?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("raw passthrough CreateComputePipelineState: {e}"))?;
            Ok(Pipeline { root, pso })
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

static COPY_RING: Mutex<Option<DescriptorRing>> = Mutex::new(None);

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
    {
        return Err(format!(
            "raw passthrough: incompatible noisy ({:?} {}x{}) vs target ({:?} {}x{})",
            nd.Format, nd.Width, nd.Height, td.Format, td.Width, td.Height
        ));
    }

    list.keep(noisy);
    list.keep(target);

    if same_copy_family(nd.Format, td.Format) {
        let raw = list.raw();
        let [se, sl] = around(noisy, ALL_SUBRESOURCES, noisy_layout, ACCESS_COPY_SOURCE);
        let [de, dl] = around(target, ALL_SUBRESOURCES, target_layout, ACCESS_COPY_DEST);
        record_textures(&raw, &[se, de]);
        // SAFETY: compatible 2D textures transitioned into COPY_SOURCE / COPY_DEST.
        unsafe { raw.CopyResource(target, noisy); }
        record_textures(&raw, &[sl, dl]);
        return Ok(());
    }

    let target_fmt = can_uav_color_target(target)
        .ok_or_else(|| format!("raw passthrough: cross-format target {:?} lacks UAV", td.Format))?;
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let device = &host.device;
    let pipe = copy_pipeline(device)?;
    let (heap, slot) = {
        let mut guard = COPY_RING.lock().unwrap_or_else(|e| e.into_inner());
        let ring = guard.get_or_insert_with(|| DescriptorRing::new(2, "raw passthrough"));
        ring.take(list, device)?
    };
    let step = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
    let off = slot * 2 * step;
    let cpu0 = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr + off };
    let cpu1 = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu0.ptr + step };
    let gpu0 = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr + off as u64 };
    unsafe {
        device.CreateShaderResourceView(noisy, Some(&srv_2d_desc(safe_color_srv_format(nd.Format))), cpu0);
        device.CreateUnorderedAccessView(target, None, Some(&uav_2d_desc(target_fmt)), cpu1);
    }
    list.keep(&heap);
    let raw = list.raw();
    let [se, sl] = around(noisy, ALL_SUBRESOURCES, noisy_layout, ACCESS_SHADER_RESOURCE);
    let [te, tl] = around(target, ALL_SUBRESOURCES, target_layout, ACCESS_UNORDERED_ACCESS);
    record_textures(&raw, &[se, te]);
    let dims = [nd.Width as u32, nd.Height];
    unsafe {
        raw.SetDescriptorHeaps(&[Some(heap)]);
        raw.SetComputeRootSignature(&pipe.root);
        raw.SetPipelineState(&pipe.pso);
        raw.SetComputeRoot32BitConstants(0, 2, dims.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu0);
        raw.Dispatch(dims[0].div_ceil(8), dims[1].div_ceil(8), 1);
    }
    record_textures(&raw, &[sl, tl]);
    Ok(())
}
