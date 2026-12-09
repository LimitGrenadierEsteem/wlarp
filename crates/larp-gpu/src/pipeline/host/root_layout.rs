//! Root descriptor layout assembly for translated shader stages.
//! Range pointers refer into a pre-reserved, non-growing owned Vec.
use super::*;

pub(super) fn translation(s: &Shader, quad: bool) -> Option<&Translated> {
    if quad { s.quad_translated() } else { s.translated() }
}
pub(super) struct RootLayout {
    pub(super) params: Vec<D3D12_ROOT_PARAMETER1>,
    pub(super) ranges: Vec<D3D12_DESCRIPTOR_RANGE1>,
    pub(super) samplers: Vec<D3D12_STATIC_SAMPLER_DESC>,
    pub(super) bound: Vec<Stage>,
}

pub(super) fn is_tabled(kind:D3D12_ROOT_PARAMETER_TYPE,slot:u8)->bool{
    if kind==D3D12_ROOT_PARAMETER_TYPE_UAV {
        !(slot==larp_shader::emit::SLOT_FAULTS
            || slot==larp_shader::emit::sites::SLOT_RT_COUNTS
            || crate::rt::is_positions_slot(slot))
    } else {
        kind==D3D12_ROOT_PARAMETER_TYPE_SRV && slot==larp_shader::emit::SLOT_TABLES
    }
}

pub(super) fn prepare(stages: &[(&Arc<Shader>, D3D12_SHADER_VISIBILITY, bool)]) -> Option<RootLayout> {
    // Reserve an upper bound before taking any range addresses. Each
    // root SRV/UAV contributes at most one table; no push can relocate
    // this storage before serialization.
    let mut range_capacity = 0usize;
    let mut param_capacity = 0usize;
    let mut sampler_capacity = 0usize;
    for &(s, _, quad) in stages {
        let t = &translation(s, quad)?.host;
        range_capacity += t.root_srvs.len() + t.root_uavs.len();
        param_capacity += 1 + t.root_cbvs.len() + t.root_srvs.len() + t.root_uavs.len();
        sampler_capacity += t.static_samplers.len();
    }
    let mut params: Vec<D3D12_ROOT_PARAMETER1> = Vec::with_capacity(param_capacity);
    let mut ranges: Vec<D3D12_DESCRIPTOR_RANGE1> = Vec::with_capacity(range_capacity);
    let mut samplers = Vec::with_capacity(sampler_capacity);
    let mut bound = Vec::with_capacity(stages.len());
    for &(shader, visibility, quad) in stages {
        let translated = translation(shader, quad)?;
        let t = &translated.host;
        let mut stage = Stage {
            shader: shader.clone(),
            user_data: None,
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            walks_listed: !t.root_srvs.iter().any(|&s| larp_shader::emit::sites::is_rtas_slot(s))
                && u64::from_str_radix(&shader.hash, 16).is_ok_and(larp_shader::emit::sites::listed),
            heap_structures: crate::shader_replace::heap_structures(&shader.hash),
            quad,
            plan: translated.binding_plan.get_or_init(|| Arc::new(Plan::of(translated))).clone(),
        };
        let dwords = t.user_data_dwords();
        if dwords > 0 {
            stage.user_data = Some((params.len() as u32, dwords));
            params.push(D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: USER_DATA_SPACE,
                        Num32BitValues: dwords,
                    },
                },
                ShaderVisibility: visibility,
            });
        }
        for (slots, kind, out) in [
            (
                &t.root_cbvs,
                D3D12_ROOT_PARAMETER_TYPE_CBV,
                &mut stage.root_cbvs,
            ),
            (
                &t.root_srvs,
                D3D12_ROOT_PARAMETER_TYPE_SRV,
                &mut stage.root_srvs,
            ),
            (
                &t.root_uavs,
                D3D12_ROOT_PARAMETER_TYPE_UAV,
                &mut stage.root_uavs,
            ),
        ] {
            for &slot in slots {
                let uav = kind == D3D12_ROOT_PARAMETER_TYPE_UAV;
                // A one-view table: the title's root UAVs, a view of
                // the buffer's host copy whose size bounds the shader's
                // writes, and our table lists (`SLOT_TABLES`), which the
                // view of the scratch chunk bounds. Everything else is a
                // root descriptor: the title's root SRVs and constant
                // views, at their bytes in the host copy
                // (`crate::draw`), and ours (the tables of strides and
                // of raw view shifts, the directory of title memory by
                // address and its fault notes, ray tracing's).
                let tabled = is_tabled(kind,slot);
                if tabled {
                    assert!(ranges.len() < ranges.capacity(), "reserved root range bound");
                    ranges.push(D3D12_DESCRIPTOR_RANGE1 {
                        RangeType: if uav {
                            D3D12_DESCRIPTOR_RANGE_TYPE_UAV
                        } else {
                            D3D12_DESCRIPTOR_RANGE_TYPE_SRV
                        },
                        NumDescriptors: 1,
                        BaseShaderRegister: u32::from(slot),
                        RegisterSpace: ROOT_CBV_SPACE,
                        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                            | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                        OffsetInDescriptorsFromTableStart: 0,
                    });
                    let range = ranges.as_ptr().wrapping_add(ranges.len() - 1);
                    out.push((slot, params.len() as u32));
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                NumDescriptorRanges: 1,
                                pDescriptorRanges: range,
                            },
                        },
                        ShaderVisibility: visibility,
                    });
                    continue;
                }
                out.push((slot, params.len() as u32));
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: kind,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                            ShaderRegister: u32::from(slot),
                            RegisterSpace: ROOT_CBV_SPACE,
                            Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                        },
                    },
                    ShaderVisibility: visibility,
                });
            }
        }
        for (n, s) in t.static_samplers.iter().enumerate() {
            samplers.push(D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER(s.filter as i32),
                AddressU: D3D12_TEXTURE_ADDRESS_MODE(s.address[0] as i32),
                AddressV: D3D12_TEXTURE_ADDRESS_MODE(s.address[1] as i32),
                AddressW: D3D12_TEXTURE_ADDRESS_MODE(s.address[2] as i32),
                MipLODBias: s.mip_lod_bias,
                MaxAnisotropy: s.max_anisotropy,
                ComparisonFunc: D3D12_COMPARISON_FUNC(s.comparison as i32),
                BorderColor: D3D12_STATIC_BORDER_COLOR(s.border as i32),
                MinLOD: s.min_lod,
                MaxLOD: s.max_lod,
                ShaderRegister: n as u32,
                RegisterSpace: SAMPLER_SPACE,
                ShaderVisibility: visibility,
            });
        }
        bound.push(stage);
    }
    Some(RootLayout {params, ranges, samplers, bound})
}
