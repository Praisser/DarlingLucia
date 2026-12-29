//! Fused `uint4` `CARD_COMPARE_AND_FETCH` compute shader (`LARP_FUSED_CARD_FETCH`).
//! Eliminates the intermediate `differs` UAV barrier and second dispatch per flight.

use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
    D3D12_DESCRIPTOR_RANGE_TYPE_UAV, D3D12_PIPELINE_STATE_FLAGS, D3D12_ROOT_PARAMETER,
    D3D12_ROOT_PARAMETER_0, D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
    D3D12_ROOT_PARAMETER_TYPE_SRV, D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_ROOT_SIGNATURE_DESC,
    D3D12_ROOT_SIGNATURE_FLAGS, D3D12_SHADER_BYTECODE, D3D12_SHADER_VISIBILITY_ALL,
    D3D_ROOT_SIGNATURE_VERSION_1_0, D3D12SerializeRootSignature, ID3D12Device,
    ID3D12PipelineState, ID3D12RootSignature,
};

#[inline]
pub(crate) fn fused_card_fetch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_FUSED_CARD_FETCH").as_deref() == Ok("1"))
}

#[inline]
pub(crate) fn all_16_aligned(size: u64) -> bool {
    size != 0 && size.is_multiple_of(16)
}

pub(crate) const CARD_COMPARE_AND_FETCH: &str = include_str!("../shaders/card_compare_and_fetch.hlsl");

pub(super) fn compile_fused(
    device: &ID3D12Device,
) -> Option<(ID3D12RootSignature, ID3D12PipelineState)> {
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::D3D12_ROOT_DESCRIPTOR;

    let cs_bytes = match crate::host::compile(
        CARD_COMPARE_AND_FETCH,
        windows::core::s!("main"),
        windows::core::s!("cs_5_1"),
    ) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, "fused card compare+fetch shader compile failed, falling back to 2-pass");
            return None;
        }
    };
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: windows::Win32::Graphics::Direct3D12::D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: 9,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 2, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 3, RegisterSpace: 0 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAGS(0),
    };
    let mut sig_blob: Option<ID3DBlob> = None;
    let _ = (D3D12_DESCRIPTOR_RANGE_TYPE_SRV, D3D12_DESCRIPTOR_RANGE_TYPE_UAV);
    // SAFETY: valid root signature desc and blob outputs.
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1_0, &mut sig_blob, None)
            .ok()?;
    }
    let sig_blob = sig_blob?;
    // SAFETY: valid serialized root signature blob and compiled CS bytecode.
    unsafe {
        let sig_bytes = std::slice::from_raw_parts(
            sig_blob.GetBufferPointer().cast::<u8>(),
            sig_blob.GetBufferSize(),
        );
        let root: ID3D12RootSignature = device.CreateRootSignature(0, sig_bytes).ok()?;
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: cs_bytes.as_ptr().cast(),
                    BytecodeLength: cs_bytes.len(),
                },
                NodeMask: 0,
                CachedPSO: Default::default(),
                Flags: D3D12_PIPELINE_STATE_FLAGS(0),
            })
            .ok()?;
        Some((root, pso))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_shader_compiles_with_d3dcompile_and_checks_alignment() {
        assert!(!all_16_aligned(0));
        assert!(!all_16_aligned(12));
        assert!(all_16_aligned(65536));
        assert_eq!(crate::host::INFLIGHT_SLOT, 4097 * 16);

        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let res = unsafe {
            D3DCompile(
                CARD_COMPARE_AND_FETCH.as_ptr().cast(),
                CARD_COMPARE_AND_FETCH.len(),
                windows::core::s!("card_compare_and_fetch_test"),
                None,
                None,
                windows::core::s!("main"),
                windows::core::s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        assert!(res.is_ok(), "CARD_COMPARE_AND_FETCH failed to compile: {res:?}");
        assert!(code.is_some());
    }
}
