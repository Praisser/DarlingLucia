//! AMD FidelityFX Denoiser 1.3-architecture compute pipelines (embedded DXIL).
//! Reflections:
//!   1. `CS_FfxReflClassify`  — 8×8 tile classification (skips matte/sky tiles)
//!   2. `CS_FfxReflReproject` — MV reprojection + 3×3 variance clamp
//!   3. `CS_FfxReflPrefilter` — roughness-weighted sparse 3×3/5×5 prefilter
//!   4. `CS_FfxReflResolve`   — temporal resolve + explicit reset + UAV output write
//!
//! RT Local Shadows:
//!   `CS_FfxShadowDenoise`    — fast depth+normal edge-stopped spatiotemporal shadow denoiser

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{
    ALL_SUBRESOURCES, DescriptorRing, FLAG_DEPTH_INV, FLAG_HAS_DEPTH, FLAG_HAS_HIT, FLAG_HAS_MV,
    FLAG_HAS_NORMALS, FLAG_IN_PLACE, PassInputs, Pipeline, ShadowInputs, can_uav_color_target,
    can_uav_shadow_target, copy_resource_into, create_rw_texture, null_srv_desc,
    safe_color_srv_format, srv_2d_desc, uav_2d_desc,
};
use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_COPY_SOURCE, ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS,
    LAYOUT_SHADER_RESOURCE, around, record_textures, srv_to_uav_around,
};
use crate::host::HostList;

const GROUP: u32 = 8;
const REFL_VIEWS_PER_FRAME: u32 = 3 + 8 + 7 + 7; // classify + reproject + prefilter + resolve
const CLASSIFY_BASE: usize = 0;
const REPROJECT_BASE: usize = 3;
const PREFILTER_BASE: usize = 11;
const RESOLVE_BASE: usize = 18;
const SHADOW_VIEWS_PER_FRAME: u32 = 6;

const HISTORY_FMT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const TILE_MASK_FMT: DXGI_FORMAT = DXGI_FORMAT_R32_UINT;
const SHADOW_HIST_FMT: DXGI_FORMAT = DXGI_FORMAT_R16_FLOAT;

struct ReflPipelines {
    classify: Pipeline,
    reproject: Pipeline,
    prefilter: Pipeline,
    resolve: Pipeline,
}

fn refl_pipelines(device: &ID3D12Device) -> Result<&'static ReflPipelines, String> {
    static MADE: OnceLock<Result<ReflPipelines, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let classify = Pipeline::from_dxil(device, super::shaders::FFX_REFL_CLASSIFY, "FFX classify")?;
        let reproject = Pipeline::from_dxil(device, super::shaders::FFX_REFL_REPROJECT, "FFX reproject")?;
        let prefilter = Pipeline::from_dxil(device, super::shaders::FFX_REFL_PREFILTER, "FFX prefilter")?;
        let resolve = Pipeline::from_dxil(device, super::shaders::FFX_REFL_RESOLVE, "FFX resolve")?;
        tracing::info!("denoiser: AMD FidelityFX 1.3 reflection DXIL pipelines ready");
        Ok(ReflPipelines { classify, reproject, prefilter, resolve })
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn shadow_pipeline(device: &ID3D12Device) -> Result<&'static Pipeline, String> {
    static MADE: OnceLock<Result<Pipeline, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let p = Pipeline::from_dxil(device, super::shaders::FFX_SHADOW_DENOISE, "FFX shadow denoise")?;
        tracing::info!("denoiser: AMD FidelityFX 1.3 shadow DXIL pipeline ready");
        Ok(p)
    })
    .as_ref()
    .map_err(Clone::clone)
}

struct ReflHistory {
    size: [u32; 2],
    copy_fmt: DXGI_FORMAT,
    tile_mask: ID3D12Resource,
    reproj: ID3D12Resource,
    var_len: ID3D12Resource,
    prefilter: ID3D12Resource,
    hist_prev: ID3D12Resource,
    hist_curr: ID3D12Resource,
    noisy_copy: Option<ID3D12Resource>,
}

struct ShadowHistory {
    size: [u32; 2],
    copy_fmt: DXGI_FORMAT,
    prev: ID3D12Resource,
    curr: ID3D12Resource,
    noisy_copy: Option<ID3D12Resource>,
}

// SAFETY: D3D12 resources are free-threaded; accessed under `STATE`.
unsafe impl Send for ReflHistory {}
unsafe impl Send for ShadowHistory {}

struct State {
    refl: Option<ReflHistory>,
    shadow: Option<ShadowHistory>,
    refl_ring: DescriptorRing,
    shadow_ring: DescriptorRing,
}

impl Default for State {
    fn default() -> Self {
        Self {
            refl: None,
            shadow: None,
            refl_ring: DescriptorRing::new(REFL_VIEWS_PER_FRAME, "FFX reflection"),
            shadow_ring: DescriptorRing::new(SHADOW_VIEWS_PER_FRAME, "FFX shadow"),
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

#[cfg(test)]
pub(super) fn is_released() -> bool {
    STATE.lock().unwrap().is_none()
}

pub(crate) fn release() {
    if let Some(old) = STATE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        crate::host::retire_release(64 << 20, old);
    }
}

fn ensure_refl_history<'a>(
    state: &'a mut State,
    device: &ID3D12Device,
    size: [u32; 2],
    need_copy: bool,
    copy_fmt: DXGI_FORMAT,
) -> Result<&'a mut ReflHistory, String> {
    let recreate = state.refl.as_ref().is_none_or(|h| h.size != size);
    if recreate {
        if let Some(old) = state.refl.take() {
            crate::host::retire_release(64 << 20, old);
        }
        let tile_size = [size[0].div_ceil(GROUP), size[1].div_ceil(GROUP)];
        let h = ReflHistory {
            size,
            copy_fmt,
            tile_mask: create_rw_texture(device, tile_size, TILE_MASK_FMT)?,
            reproj: create_rw_texture(device, size, HISTORY_FMT)?,
            var_len: create_rw_texture(device, size, HISTORY_FMT)?,
            prefilter: create_rw_texture(device, size, HISTORY_FMT)?,
            hist_prev: create_rw_texture(device, size, HISTORY_FMT)?,
            hist_curr: create_rw_texture(device, size, HISTORY_FMT)?,
            noisy_copy: if need_copy { Some(create_rw_texture(device, size, copy_fmt)?) } else { None },
        };
        tracing::info!(?size, "denoiser: allocated FidelityFX 1.3 reflection history textures");
        state.refl = Some(h);
    } else if need_copy {
        let h = state.refl.as_mut().unwrap();
        if h.noisy_copy.is_none() || h.copy_fmt != copy_fmt {
            h.noisy_copy = Some(create_rw_texture(device, size, copy_fmt)?);
            h.copy_fmt = copy_fmt;
        }
    }
    Ok(state.refl.as_mut().unwrap())
}

pub(crate) fn record_reflection(list: &HostList, inputs: &PassInputs<'_>) -> Result<(), String> {
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let device = &host.device;
    let pipes = refl_pipelines(device)?;

    let [w, h] = inputs.size;
    let gx = w.div_ceil(GROUP);
    let gy = h.div_ceil(GROUP);
    let in_place = inputs.noisy.as_raw() == inputs.target.as_raw();
    let target_fmt = can_uav_color_target(inputs.target)
        .ok_or_else(|| "FFX 1.3: target lacks ALLOW_UNORDERED_ACCESS or uses unsupported sRGB format".to_owned())?;
    let noisy_fmt = safe_color_srv_format(unsafe { inputs.noisy.GetDesc() }.Format);

    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    let (heap, slot) = state.refl_ring.take(list, device)?;
    let hist = ensure_refl_history(state, device, inputs.size, in_place, noisy_fmt)?;
    let step_desc = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
    let slot_off = slot * REFL_VIEWS_PER_FRAME as usize * step_desc;
    let cpu_base = unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr + slot_off;
    let gpu_base = unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr + slot_off as u64;
    let cpu_at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + i * step_desc };
    let gpu_at = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + (i * step_desc) as u64 };

    let noisy_srv_res = if in_place { hist.noisy_copy.as_ref().unwrap() } else { inputs.noisy };

    list.keep(&heap);
    list.keep(inputs.noisy);
    list.keep(inputs.target);
    list.keep(inputs.normals_rough);
    if let Some(d) = inputs.depth { list.keep(d); }
    if let Some(ht) = inputs.hit { list.keep(ht); }
    if let Some(mv) = inputs.mv { list.keep(mv); }
    list.keep(&hist.tile_mask);
    list.keep(&hist.reproj);
    list.keep(&hist.var_len);
    list.keep(&hist.prefilter);
    list.keep(&hist.hist_prev);
    list.keep(&hist.hist_curr);
    if let Some(c) = &hist.noisy_copy { list.keep(c); }

    let mut flags = 0u32;
    if inputs.depth.is_some() { flags |= FLAG_HAS_DEPTH; }
    if inputs.hit.is_some() { flags |= FLAG_HAS_HIT; }
    if inputs.mv.is_some() { flags |= FLAG_HAS_MV; }
    if inputs.depth_inverted { flags |= FLAG_DEPTH_INV; }
    if in_place { flags |= FLAG_IN_PLACE; }

    unsafe {
        let nr_fmt = inputs.normals_rough.GetDesc().Format;
        let depth_fmt = inputs.depth.map_or(DXGI_FORMAT_R32_FLOAT, |t| super::safe_depth_srv_format(t.GetDesc().Format));
        let hit_fmt = inputs.hit.map_or(DXGI_FORMAT_R16_FLOAT, |t| super::safe_hit_srv_format(t.GetDesc().Format));
        let mv_fmt = inputs.mv.map_or(DXGI_FORMAT_R16G16_FLOAT, |t| t.GetDesc().Format);

        // Pass 1: Classify (2 SRV + 1 UAV)
        device.CreateShaderResourceView(inputs.normals_rough, Some(&srv_2d_desc(nr_fmt)), cpu_at(CLASSIFY_BASE));
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(CLASSIFY_BASE + 1));
        device.CreateUnorderedAccessView(&hist.tile_mask, None, Some(&uav_2d_desc(TILE_MASK_FMT)), cpu_at(CLASSIFY_BASE + 2));

        // Pass 2: Reproject (6 SRV + 2 UAV)
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(REPROJECT_BASE));
        device.CreateShaderResourceView(inputs.normals_rough, Some(&srv_2d_desc(nr_fmt)), cpu_at(REPROJECT_BASE + 1));
        if let Some(d) = inputs.depth {
            device.CreateShaderResourceView(d, Some(&srv_2d_desc(depth_fmt)), cpu_at(REPROJECT_BASE + 2));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R32_FLOAT)), cpu_at(REPROJECT_BASE + 2));
        }
        if let Some(mv) = inputs.mv {
            device.CreateShaderResourceView(mv, Some(&srv_2d_desc(mv_fmt)), cpu_at(REPROJECT_BASE + 3));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R16G16_FLOAT)), cpu_at(REPROJECT_BASE + 3));
        }
        device.CreateShaderResourceView(&hist.hist_prev, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(REPROJECT_BASE + 4));
        device.CreateShaderResourceView(&hist.tile_mask, Some(&srv_2d_desc(TILE_MASK_FMT)), cpu_at(REPROJECT_BASE + 5));
        device.CreateUnorderedAccessView(&hist.reproj, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(REPROJECT_BASE + 6));
        device.CreateUnorderedAccessView(&hist.var_len, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(REPROJECT_BASE + 7));

        // Pass 3: Prefilter (6 SRV + 1 UAV)
        device.CreateShaderResourceView(&hist.reproj, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(PREFILTER_BASE));
        device.CreateShaderResourceView(&hist.var_len, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(PREFILTER_BASE + 1));
        device.CreateShaderResourceView(inputs.normals_rough, Some(&srv_2d_desc(nr_fmt)), cpu_at(PREFILTER_BASE + 2));
        if let Some(d) = inputs.depth {
            device.CreateShaderResourceView(d, Some(&srv_2d_desc(depth_fmt)), cpu_at(PREFILTER_BASE + 3));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R32_FLOAT)), cpu_at(PREFILTER_BASE + 3));
        }
        if let Some(ht) = inputs.hit {
            device.CreateShaderResourceView(ht, Some(&srv_2d_desc(hit_fmt)), cpu_at(PREFILTER_BASE + 4));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R16_FLOAT)), cpu_at(PREFILTER_BASE + 4));
        }
        device.CreateShaderResourceView(&hist.tile_mask, Some(&srv_2d_desc(TILE_MASK_FMT)), cpu_at(PREFILTER_BASE + 5));
        device.CreateUnorderedAccessView(&hist.prefilter, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(PREFILTER_BASE + 6));

        // Pass 4: Resolve (5 SRV + 2 UAV)
        device.CreateShaderResourceView(&hist.prefilter, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(RESOLVE_BASE));
        device.CreateShaderResourceView(&hist.reproj, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(RESOLVE_BASE + 1));
        device.CreateShaderResourceView(&hist.var_len, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(RESOLVE_BASE + 2));
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(RESOLVE_BASE + 3));
        device.CreateShaderResourceView(&hist.tile_mask, Some(&srv_2d_desc(TILE_MASK_FMT)), cpu_at(RESOLVE_BASE + 4));
        device.CreateUnorderedAccessView(inputs.target, None, Some(&uav_2d_desc(target_fmt)), cpu_at(RESOLVE_BASE + 5));
        device.CreateUnorderedAccessView(&hist.hist_curr, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(RESOLVE_BASE + 6));
    }

    let raw = list.raw();
    if in_place {
        copy_resource_into(&raw, inputs.noisy, inputs.noisy_layout, noisy_srv_res);
    }

    let mut restore_ext = Vec::new();
    if !in_place {
        let [e, l] = around(inputs.noisy, ALL_SUBRESOURCES, inputs.noisy_layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }
    let [tgt_e, tgt_l] = around(inputs.target, ALL_SUBRESOURCES, inputs.target_layout, ACCESS_UNORDERED_ACCESS);
    record_textures(&raw, &[tgt_e]);
    restore_ext.push(tgt_l);
    if let (Some(d), Some(layout)) = (inputs.depth, inputs.depth_layout) {
        let [e, l] = around(d, ALL_SUBRESOURCES, layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }
    if let (Some(ht), Some(layout)) = (inputs.hit, inputs.hit_layout) {
        let [e, l] = around(ht, ALL_SUBRESOURCES, layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }
    if let (Some(mv), Some(layout)) = (inputs.mv, inputs.mv_layout) {
        let [e, l] = around(mv, ALL_SUBRESOURCES, layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }

    // Pass 1: Classify
    let [tm_uav, tm_srv] = srv_to_uav_around(&hist.tile_mask);
    record_textures(&raw, &[tm_uav]);
    let p1: [u32; 4] = [w, h, gx, 0.78f32.to_bits()];
    unsafe {
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pipes.classify.root);
        raw.SetPipelineState(&pipes.classify.pso);
        raw.SetComputeRoot32BitConstants(0, 4, p1.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(CLASSIFY_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[tm_srv]);

    // Pass 2: Reproject
    let [rp_uav, rp_srv] = srv_to_uav_around(&hist.reproj);
    let [vl_uav, vl_srv] = srv_to_uav_around(&hist.var_len);
    record_textures(&raw, &[rp_uav, vl_uav]);
    let p2: [u32; 8] = [
        w,
        h,
        flags,
        u32::from(inputs.reset),
        0.88f32.to_bits(),
        1.35f32.to_bits(),
        inputs.mv_scale[0].to_bits(),
        inputs.mv_scale[1].to_bits(),
    ];
    unsafe {
        raw.SetComputeRootSignature(&pipes.reproject.root);
        raw.SetPipelineState(&pipes.reproject.pso);
        raw.SetComputeRoot32BitConstants(0, 8, p2.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(REPROJECT_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[rp_srv, vl_srv]);

    // Pass 3: Prefilter
    let [pf_uav, pf_srv] = srv_to_uav_around(&hist.prefilter);
    record_textures(&raw, &[pf_uav]);
    let p3: [u32; 8] = [
        w,
        h,
        flags,
        36.0f32.to_bits(),
        72.0f32.to_bits(),
        1.25f32.to_bits(),
        0,
        0,
    ];
    unsafe {
        raw.SetComputeRootSignature(&pipes.prefilter.root);
        raw.SetPipelineState(&pipes.prefilter.pso);
        raw.SetComputeRoot32BitConstants(0, 8, p3.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(PREFILTER_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[pf_srv]);

    // Pass 4: Resolve
    let [hc_uav, hc_srv] = srv_to_uav_around(&hist.hist_curr);
    record_textures(&raw, &[hc_uav]);
    let p4: [u32; 4] = [w, h, flags, u32::from(inputs.reset)];
    unsafe {
        raw.SetComputeRootSignature(&pipes.resolve.root);
        raw.SetPipelineState(&pipes.resolve.pso);
        raw.SetComputeRoot32BitConstants(0, 4, p4.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(RESOLVE_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[hc_srv]);

    // Copy history for next frame.
    let [de, dl] = around(&hist.hist_prev, ALL_SUBRESOURCES, LAYOUT_SHADER_RESOURCE, ACCESS_COPY_DEST);
    let [se, sl] = around(&hist.hist_curr, ALL_SUBRESOURCES, LAYOUT_SHADER_RESOURCE, ACCESS_COPY_SOURCE);
    record_textures(&raw, &[de, se]);
    unsafe { raw.CopyResource(&hist.hist_prev, &hist.hist_curr); }
    record_textures(&raw, &[dl, sl]);

    record_textures(&raw, &restore_ext);
    Ok(())
}

pub(crate) fn record_shadow(list: &HostList, inputs: &ShadowInputs<'_>) -> Result<(), String> {
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let device = &host.device;
    let pipe = shadow_pipeline(device)?;

    let [w, h] = inputs.size;
    let in_place = inputs.noisy.as_raw() == inputs.target.as_raw();
    let target_fmt = can_uav_shadow_target(inputs.target)
        .ok_or_else(|| "FFX 1.3 shadow: target lacks ALLOW_UNORDERED_ACCESS or uses unsupported format".to_owned())?;
    let noisy_fmt = unsafe { inputs.noisy.GetDesc() }.Format;

    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    let recreate = state.shadow.as_ref().is_none_or(|s| s.size != inputs.size);
    if recreate {
        if let Some(old) = state.shadow.take() {
            crate::host::retire_release(16 << 20, old);
        }
        state.shadow = Some(ShadowHistory {
            size: inputs.size,
            copy_fmt: noisy_fmt,
            prev: create_rw_texture(device, inputs.size, SHADOW_HIST_FMT)?,
            curr: create_rw_texture(device, inputs.size, SHADOW_HIST_FMT)?,
            noisy_copy: if in_place { Some(create_rw_texture(device, inputs.size, noisy_fmt)?) } else { None },
        });
    } else if in_place {
        let s = state.shadow.as_mut().unwrap();
        if s.noisy_copy.is_none() || s.copy_fmt != noisy_fmt {
            s.noisy_copy = Some(create_rw_texture(device, inputs.size, noisy_fmt)?);
            s.copy_fmt = noisy_fmt;
        }
    }
    let sh = state.shadow.as_mut().unwrap();
    let (heap, slot) = state.shadow_ring.take(list, device)?;
    let step_desc = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
    let slot_off = slot * SHADOW_VIEWS_PER_FRAME as usize * step_desc;
    let cpu_base = unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr + slot_off;
    let gpu_base = unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr + slot_off as u64;
    let cpu_at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + i * step_desc };

    let noisy_srv_res = if in_place { sh.noisy_copy.as_ref().unwrap() } else { inputs.noisy };
    list.keep(&heap);
    list.keep(inputs.noisy);
    list.keep(inputs.target);
    if let Some(d) = inputs.depth { list.keep(d); }
    if let Some(n) = inputs.normals_rough { list.keep(n); }
    list.keep(&sh.prev);
    list.keep(&sh.curr);
    if let Some(c) = &sh.noisy_copy { list.keep(c); }

    let mut flags = 0u32;
    if inputs.depth.is_some() { flags |= FLAG_HAS_DEPTH; }
    if inputs.normals_rough.is_some() { flags |= FLAG_HAS_NORMALS; }

    unsafe {
        let depth_fmt = inputs.depth.map_or(DXGI_FORMAT_R32_FLOAT, |t| super::safe_depth_srv_format(t.GetDesc().Format));
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(0));
        if let Some(d) = inputs.depth {
            device.CreateShaderResourceView(d, Some(&srv_2d_desc(depth_fmt)), cpu_at(1));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R32_FLOAT)), cpu_at(1));
        }
        if let Some(n) = inputs.normals_rough {
            device.CreateShaderResourceView(n, Some(&srv_2d_desc(n.GetDesc().Format)), cpu_at(2));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(HISTORY_FMT)), cpu_at(2));
        }
        device.CreateShaderResourceView(&sh.prev, Some(&srv_2d_desc(SHADOW_HIST_FMT)), cpu_at(3));
        device.CreateUnorderedAccessView(inputs.target, None, Some(&uav_2d_desc(target_fmt)), cpu_at(4));
        device.CreateUnorderedAccessView(&sh.curr, None, Some(&uav_2d_desc(SHADOW_HIST_FMT)), cpu_at(5));
    }

    let raw = list.raw();
    if in_place {
        copy_resource_into(&raw, inputs.noisy, inputs.noisy_layout, noisy_srv_res);
    }
    let mut restore_ext = Vec::new();
    if !in_place {
        let [e, l] = around(inputs.noisy, ALL_SUBRESOURCES, inputs.noisy_layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }
    let [te, tl] = around(inputs.target, ALL_SUBRESOURCES, inputs.target_layout, ACCESS_UNORDERED_ACCESS);
    record_textures(&raw, &[te]);
    restore_ext.push(tl);
    if let (Some(d), Some(layout)) = (inputs.depth, inputs.depth_layout) {
        let [e, l] = around(d, ALL_SUBRESOURCES, layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[e]);
        restore_ext.push(l);
    }

    let [cu, cs] = srv_to_uav_around(&sh.curr);
    record_textures(&raw, &[cu]);
    let p: [u32; 8] = [
        w,
        h,
        flags,
        u32::from(inputs.reset),
        24.0f32.to_bits(),
        64.0f32.to_bits(),
        0.18f32.to_bits(),
        0,
    ];
    unsafe {
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pipe.root);
        raw.SetPipelineState(&pipe.pso);
        raw.SetComputeRoot32BitConstants(0, 8, p.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base });
        raw.Dispatch(w.div_ceil(GROUP), h.div_ceil(GROUP), 1);
    }
    record_textures(&raw, &[cs]);

    let [de, dl] = around(&sh.prev, ALL_SUBRESOURCES, LAYOUT_SHADER_RESOURCE, ACCESS_COPY_DEST);
    let [se, sl] = around(&sh.curr, ALL_SUBRESOURCES, LAYOUT_SHADER_RESOURCE, ACCESS_COPY_SOURCE);
    record_textures(&raw, &[de, se]);
    unsafe { raw.CopyResource(&sh.prev, &sh.curr); }
    record_textures(&raw, &[dl, sl]);

    record_textures(&raw, &restore_ext);
    Ok(())
}
