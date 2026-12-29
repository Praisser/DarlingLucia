//! NVIDIA NRD ReBLUR-architecture spatiotemporal compute denoiser (embedded DXIL).
//! Pipeline:
//!   1. `CS_ReblurTemporal`  — virtual-motion specular parallax reprojection + anti-lag YCoCg clamp
//!   2. `CS_ReblurAtrous` ×3 — hitT contact-hardening & geometry edge-stopped filter (steps 1, 2, 4)
//!   3. `CS_ReblurStabilize` — history stabilize & UAV output write

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::{
    ALL_SUBRESOURCES, DescriptorRing, FLAG_DEPTH_INV, FLAG_HAS_CAMERA, FLAG_HAS_DEPTH,
    FLAG_HAS_HIT, FLAG_HAS_MV, FLAG_IN_PLACE, FLAG_RESET, PassInputs, Pipeline,
    can_uav_color_target, copy_resource_into, create_rw_texture, null_srv_desc,
    safe_color_srv_format, srv_2d_desc, uav_2d_desc,
};
use crate::barriers::{
    ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, around, record_textures, srv_to_uav_around,
};
use crate::host::HostList;

const GROUP: u32 = 8;
const TEMPORAL_BASE: usize = 0;
const ATROUS_BASE: usize = 9;
const STABILIZE_BASE: usize = ATROUS_BASE + 3 * 6; // 27
// We run 3 A-Trous iterations so give each iteration its own 6-view sub-slot!
const VIEWS_PER_FRAME: u32 = 9 + 6 * 3 + 6;
const _: () = assert!(STABILIZE_BASE + 6 <= VIEWS_PER_FRAME as usize);

const HISTORY_FMT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

struct Pipelines {
    temporal: Pipeline,
    atrous: Pipeline,
    stabilize: Pipeline,
}

fn pipelines(device: &ID3D12Device) -> Result<&'static Pipelines, String> {
    static MADE: OnceLock<Result<Pipelines, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let temporal = Pipeline::from_dxil(device, super::shaders::REBLUR_TEMPORAL, "ReBLUR temporal")?;
        let atrous = Pipeline::from_dxil(device, super::shaders::REBLUR_ATROUS, "ReBLUR A-Trous")?;
        let stabilize = Pipeline::from_dxil(device, super::shaders::REBLUR_STABILIZE, "ReBLUR stabilize")?;
        tracing::info!("denoiser: NRD ReBLUR embedded DXIL pipelines ready");
        Ok(Pipelines { temporal, atrous, stabilize })
    })
    .as_ref()
    .map_err(Clone::clone)
}

struct History {
    size: [u32; 2],
    copy_fmt: DXGI_FORMAT,
    rad_var_curr: ID3D12Resource,
    rad_var_prev: ID3D12Resource,
    atrous_a: ID3D12Resource,
    atrous_b: ID3D12Resource,
    hist_norm_curr: ID3D12Resource,
    hist_norm_prev: ID3D12Resource,
    noisy_copy: Option<ID3D12Resource>,
}

// SAFETY: D3D12 resources are free-threaded; accessed under `STATE`.
unsafe impl Send for History {}

struct State {
    history: Option<History>,
    ring: DescriptorRing,
}

impl Default for State {
    fn default() -> Self {
        Self { history: None, ring: DescriptorRing::new(VIEWS_PER_FRAME, "ReBLUR") }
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

fn ensure_history<'a>(
    state: &'a mut State,
    device: &ID3D12Device,
    size: [u32; 2],
    need_copy: bool,
    copy_fmt: DXGI_FORMAT,
) -> Result<&'a mut History, String> {
    let recreate = state.history.as_ref().is_none_or(|h| h.size != size);
    if recreate {
        if let Some(old) = state.history.take() {
            crate::host::retire_release(64 << 20, old);
        }
        let h = History {
            size,
            copy_fmt,
            rad_var_curr: create_rw_texture(device, size, HISTORY_FMT)?,
            rad_var_prev: create_rw_texture(device, size, HISTORY_FMT)?,
            atrous_a: create_rw_texture(device, size, HISTORY_FMT)?,
            atrous_b: create_rw_texture(device, size, HISTORY_FMT)?,
            hist_norm_curr: create_rw_texture(device, size, HISTORY_FMT)?,
            hist_norm_prev: create_rw_texture(device, size, HISTORY_FMT)?,
            noisy_copy: if need_copy { Some(create_rw_texture(device, size, copy_fmt)?) } else { None },
        };
        tracing::info!(?size, "denoiser: allocated NRD ReBLUR history textures");
        state.history = Some(h);
    } else if need_copy {
        let h = state.history.as_mut().unwrap();
        if h.noisy_copy.is_none() || h.copy_fmt != copy_fmt {
            h.noisy_copy = Some(create_rw_texture(device, size, copy_fmt)?);
            h.copy_fmt = copy_fmt;
        }
    }
    Ok(state.history.as_mut().unwrap())
}

pub(crate) fn record(list: &HostList, inputs: &PassInputs<'_>) -> Result<(), String> {
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let device = &host.device;
    let pipes = pipelines(device)?;

    let [w, h] = inputs.size;
    let in_place = inputs.noisy.as_raw() == inputs.target.as_raw();
    let target_fmt = can_uav_color_target(inputs.target)
        .ok_or_else(|| "ReBLUR: target lacks ALLOW_UNORDERED_ACCESS or uses unsupported sRGB format".to_owned())?;
    // SAFETY: live D3D12 resource.
    let noisy_fmt = safe_color_srv_format(unsafe { inputs.noisy.GetDesc() }.Format);

    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    let (heap, slot) = state.ring.take(list, device)?;
    let hist = ensure_history(state, device, inputs.size, in_place, noisy_fmt)?;
    let step_desc = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
    let slot_off = slot * VIEWS_PER_FRAME as usize * step_desc;
    let cpu_base = unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr + slot_off;
    let gpu_base = unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr + slot_off as u64;
    let cpu_at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + i * step_desc };
    let gpu_at = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + (i * step_desc) as u64 };

    let noisy_srv_res = if in_place {
        hist.noisy_copy.as_ref().unwrap()
    } else {
        inputs.noisy
    };

    // Keep all referenced resources alive through GPU execution.
    list.keep(&heap);
    list.keep(inputs.noisy);
    list.keep(inputs.target);
    list.keep(inputs.normals_rough);
    if let Some(d) = inputs.depth { list.keep(d); }
    if let Some(ht) = inputs.hit { list.keep(ht); }
    if let Some(mv) = inputs.mv { list.keep(mv); }
    list.keep(&hist.rad_var_curr);
    list.keep(&hist.rad_var_prev);
    list.keep(&hist.atrous_a);
    list.keep(&hist.atrous_b);
    list.keep(&hist.hist_norm_curr);
    list.keep(&hist.hist_norm_prev);
    if let Some(c) = &hist.noisy_copy { list.keep(c); }

    let mut flags = 0u32;
    if inputs.reset { flags |= FLAG_RESET; }
    if inputs.depth.is_some() { flags |= FLAG_HAS_DEPTH; }
    if inputs.hit.is_some() { flags |= FLAG_HAS_HIT; }
    if inputs.mv.is_some() { flags |= FLAG_HAS_MV; }
    if inputs.has_camera { flags |= FLAG_HAS_CAMERA; }
    if inputs.depth_inverted { flags |= FLAG_DEPTH_INV; }
    if in_place { flags |= FLAG_IN_PLACE; }

    // Fill descriptor tables safely before dispatch.
    unsafe {
        let nr_fmt = inputs.normals_rough.GetDesc().Format;
        let depth_fmt = inputs.depth.map_or(DXGI_FORMAT_R32_FLOAT, |t| super::safe_depth_srv_format(t.GetDesc().Format));
        let hit_fmt = inputs.hit.map_or(DXGI_FORMAT_R16_FLOAT, |t| super::safe_hit_srv_format(t.GetDesc().Format));
        let mv_fmt = inputs.mv.map_or(DXGI_FORMAT_R16G16_FLOAT, |t| t.GetDesc().Format);

        // Pass 1: Temporal (base = TEMPORAL_BASE, 7 SRV + 2 UAV)
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(TEMPORAL_BASE));
        device.CreateShaderResourceView(inputs.normals_rough, Some(&srv_2d_desc(nr_fmt)), cpu_at(TEMPORAL_BASE + 1));
        if let Some(d) = inputs.depth {
            device.CreateShaderResourceView(d, Some(&srv_2d_desc(depth_fmt)), cpu_at(TEMPORAL_BASE + 2));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R32_FLOAT)), cpu_at(TEMPORAL_BASE + 2));
        }
        if let Some(ht) = inputs.hit {
            device.CreateShaderResourceView(ht, Some(&srv_2d_desc(hit_fmt)), cpu_at(TEMPORAL_BASE + 3));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R16_FLOAT)), cpu_at(TEMPORAL_BASE + 3));
        }
        if let Some(mv) = inputs.mv {
            device.CreateShaderResourceView(mv, Some(&srv_2d_desc(mv_fmt)), cpu_at(TEMPORAL_BASE + 4));
        } else {
            device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R16G16_FLOAT)), cpu_at(TEMPORAL_BASE + 4));
        }
        device.CreateShaderResourceView(&hist.rad_var_prev, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(TEMPORAL_BASE + 5));
        device.CreateShaderResourceView(&hist.hist_norm_prev, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(TEMPORAL_BASE + 6));
        device.CreateUnorderedAccessView(&hist.rad_var_curr, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(TEMPORAL_BASE + 7));
        device.CreateUnorderedAccessView(&hist.hist_norm_curr, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(TEMPORAL_BASE + 8));

        // Pass 2: A-Trous ×3 (steps 1, 2, 4)
        let ping_pairs: [(&ID3D12Resource, &ID3D12Resource); 3] = [
            (&hist.rad_var_curr, &hist.atrous_a),
            (&hist.atrous_a, &hist.atrous_b),
            (&hist.atrous_b, &hist.atrous_a),
        ];
        for (iter, &(src, dst)) in ping_pairs.iter().enumerate() {
            let b = ATROUS_BASE + iter * 6;
            device.CreateShaderResourceView(src, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(b));
            device.CreateShaderResourceView(inputs.normals_rough, Some(&srv_2d_desc(nr_fmt)), cpu_at(b + 1));
            if let Some(d) = inputs.depth {
                device.CreateShaderResourceView(d, Some(&srv_2d_desc(depth_fmt)), cpu_at(b + 2));
            } else {
                device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R32_FLOAT)), cpu_at(b + 2));
            }
            if let Some(ht) = inputs.hit {
                device.CreateShaderResourceView(ht, Some(&srv_2d_desc(hit_fmt)), cpu_at(b + 3));
            } else {
                device.CreateShaderResourceView(None, Some(&null_srv_desc(DXGI_FORMAT_R16_FLOAT)), cpu_at(b + 3));
            }
            device.CreateShaderResourceView(&hist.hist_norm_curr, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(b + 4));
            device.CreateUnorderedAccessView(dst, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(b + 5));
        }

        // Pass 3: Stabilize (4 SRV + 2 UAV)
        device.CreateShaderResourceView(&hist.atrous_a, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(STABILIZE_BASE));
        device.CreateShaderResourceView(&hist.rad_var_curr, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(STABILIZE_BASE + 1));
        device.CreateShaderResourceView(&hist.hist_norm_curr, Some(&srv_2d_desc(HISTORY_FMT)), cpu_at(STABILIZE_BASE + 2));
        device.CreateShaderResourceView(noisy_srv_res, Some(&srv_2d_desc(noisy_fmt)), cpu_at(STABILIZE_BASE + 3));
        device.CreateUnorderedAccessView(inputs.target, None, Some(&uav_2d_desc(target_fmt)), cpu_at(STABILIZE_BASE + 4));
        device.CreateUnorderedAccessView(&hist.rad_var_prev, None, Some(&uav_2d_desc(HISTORY_FMT)), cpu_at(STABILIZE_BASE + 5));
    }

    let raw = list.raw();
    if in_place {
        copy_resource_into(&raw, inputs.noisy, inputs.noisy_layout, noisy_srv_res);
    }

    // Transition external resources into SRV/UAV as needed.
    let mut restore_ext = Vec::new();
    if !in_place {
        let [enter, leave] = around(inputs.noisy, ALL_SUBRESOURCES, inputs.noisy_layout, ACCESS_SHADER_RESOURCE);
        record_textures(&raw, &[enter]);
        restore_ext.push(leave);
    }
    let [tgt_enter, tgt_leave] = around(inputs.target, ALL_SUBRESOURCES, inputs.target_layout, ACCESS_UNORDERED_ACCESS);
    record_textures(&raw, &[tgt_enter]);
    restore_ext.push(tgt_leave);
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

    let gx = w.div_ceil(GROUP);
    let gy = h.div_ceil(GROUP);

    // Pack Pass 1 constants (44 dwords <= 64 dword D3D12 limit).
    let mut p1 = [0u32; 44];
    p1[0] = w;
    p1[1] = h;
    p1[2] = flags;
    p1[3] = inputs.frame_index;
    for r in 0..4 {
        for c in 0..4 {
            p1[4 + r * 4 + c] = inputs.prev_view_proj[r][c].to_bits();
            p1[20 + r * 4 + c] = inputs.inv_curr_view_proj[r][c].to_bits();
        }
    }
    p1[36] = inputs.cam_pos[0].to_bits();
    p1[37] = inputs.cam_pos[1].to_bits();
    p1[38] = inputs.cam_pos[2].to_bits();
    p1[39] = 1.0f32.to_bits();
    p1[40] = inputs.mv_scale[0].to_bits();
    p1[41] = inputs.mv_scale[1].to_bits();
    p1[42] = 0;
    p1[43] = 0;

    // Pass 1: Temporal
    let [rv_to_uav, rv_to_srv] = srv_to_uav_around(&hist.rad_var_curr);
    let [hn_to_uav, hn_to_srv] = srv_to_uav_around(&hist.hist_norm_curr);
    record_textures(&raw, &[rv_to_uav, hn_to_uav]);
    unsafe {
        raw.SetDescriptorHeaps(&[Some(heap.clone())]);
        raw.SetComputeRootSignature(&pipes.temporal.root);
        raw.SetPipelineState(&pipes.temporal.pso);
        raw.SetComputeRoot32BitConstants(0, 44, p1.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(TEMPORAL_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[rv_to_srv, hn_to_srv]);

    // Pass 2: A-Trous ×3 (step sizes 1, 2, 4)
    let steps = [1u32, 2, 4];
    let dsts = [&hist.atrous_a, &hist.atrous_b, &hist.atrous_a];
    unsafe {
        raw.SetComputeRootSignature(&pipes.atrous.root);
        raw.SetPipelineState(&pipes.atrous.pso);
    }
    for (iter, (&step_size, dst)) in steps.iter().zip(dsts.iter()).enumerate() {
        let [to_uav, to_srv] = srv_to_uav_around(dst);
        record_textures(&raw, &[to_uav]);
        let p2: [u32; 8] = [
            w,
            h,
            step_size,
            flags,
            1.25f32.to_bits(), // phi_color (sharper reflection edge-stop)
            48.0f32.to_bits(), // phi_normal
            96.0f32.to_bits(), // phi_depth
            2.0f32.to_bits(),  // hit_weight (contact-hardening scale)
        ];
        unsafe {
            raw.SetComputeRoot32BitConstants(0, 8, p2.as_ptr().cast(), 0);
            raw.SetComputeRootDescriptorTable(1, gpu_at(ATROUS_BASE + iter * 6));
            raw.Dispatch(gx, gy, 1);
        }
        record_textures(&raw, &[to_srv]);
    }

    // Pass 3: Stabilize -> target_out & stabilized prev history
    let [prev_to_uav, prev_to_srv] = srv_to_uav_around(&hist.rad_var_prev);
    record_textures(&raw, &[prev_to_uav]);
    let p3: [u32; 4] = [w, h, flags, u32::from(inputs.reset)];
    unsafe {
        raw.SetComputeRootSignature(&pipes.stabilize.root);
        raw.SetPipelineState(&pipes.stabilize.pso);
        raw.SetComputeRoot32BitConstants(0, 4, p3.as_ptr().cast(), 0);
        raw.SetComputeRootDescriptorTable(1, gpu_at(STABILIZE_BASE));
        raw.Dispatch(gx, gy, 1);
    }
    record_textures(&raw, &[prev_to_srv]);

    // Copy current normals+history length into prev slot for next frame.
    let [dst_c_enter, dst_c_leave] = around(&hist.hist_norm_prev, ALL_SUBRESOURCES, crate::barriers::LAYOUT_SHADER_RESOURCE, crate::barriers::ACCESS_COPY_DEST);
    let [src_c_enter, src_c_leave] = around(&hist.hist_norm_curr, ALL_SUBRESOURCES, crate::barriers::LAYOUT_SHADER_RESOURCE, crate::barriers::ACCESS_COPY_SOURCE);
    record_textures(&raw, &[dst_c_enter, src_c_enter]);
    unsafe { raw.CopyResource(&hist.hist_norm_prev, &hist.hist_norm_curr); }
    record_textures(&raw, &[dst_c_leave, src_c_leave]);

    // Restore all external title resource layouts cleanly.
    record_textures(&raw, &restore_ext);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stabilize_base_does_not_collide_with_atrous_slots() {
        assert_eq!(STABILIZE_BASE, 27);
        const { assert!(STABILIZE_BASE >= ATROUS_BASE + 3 * 6) };
        assert!(STABILIZE_BASE + 6 <= VIEWS_PER_FRAME as usize);
    }
}
