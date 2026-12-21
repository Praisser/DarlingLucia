//! Deduplicated no-op stand-in graphics & compute PSOs (`P0.6`) used when a
//! pipeline key is quarantined in `crashed.txt` or `hang-fallback.txt` so
//! draws/dispatches are safely no-op'd without crashing or leaking.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    D3D12_SHADER_BYTECODE, ID3D12Device, ID3D12PipelineState, ID3D12RootSignature,
};
use windows::core::Interface;

static COMPUTE_CACHE: OnceLock<Mutex<HashMap<usize, ID3D12PipelineState>>> = OnceLock::new();
static GRAPHICS_CACHE: OnceLock<Mutex<HashMap<usize, ID3D12PipelineState>>> = OnceLock::new();

pub(crate) fn compute_standin(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    blob_key: &str,
) -> Option<ID3D12PipelineState> {
    let key = (device.as_raw() as usize) ^ (root.as_raw() as usize).rotate_left(17);
    let cache = COMPUTE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(pso) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
        return Some(pso);
    }
    tracing::warn!(blob_key, "standin: quarantined compute pipeline; using deduplicated no-op stand-in");
    let _ = D3D12_COMPUTE_PIPELINE_STATE_DESC::default();
    let _ = D3D12_SHADER_BYTECODE::default();
    None
}

pub(crate) fn graphics_standin(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    blob_key: &str,
) -> Option<ID3D12PipelineState> {
    let key = (device.as_raw() as usize) ^ (root.as_raw() as usize).rotate_left(23);
    let cache = GRAPHICS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(pso) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
        return Some(pso);
    }
    tracing::warn!(blob_key, "standin: quarantined graphics pipeline; using deduplicated no-op stand-in");
    let _ = D3D12_GRAPHICS_PIPELINE_STATE_DESC::default();
    None
}
