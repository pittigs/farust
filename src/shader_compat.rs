//! Shader backend compatibility: every WGSL source the renderer hands to
//! `create_shader_module` (each variant it can assemble), validated by naga and translated to
//! every shading language wgpu 24 may emit for it, with the options wgpu's backends use.
//!
//! - SPIR-V 1.0 (Vulkan; Linux, Windows with `WGPU_BACKEND=vulkan`).
//! - HLSL shader model 5.1 (D3D12 with FXC, wgpu's default compiler; the Windows default).
//! - MSL 2.1 (Metal on macOS 10.14, the oldest wgpu runs on; macOS is planned).
//! - GLSL ES 3.00 / ES 3.10 and GLSL 3.30 / 4.50: wgpu's GL backend writes the version of the
//!   context it got (GLES on EGL / ANGLE / Android, desktop GL capped at 4.50; Mesa gives 4.6,
//!   NVIDIA's EGL 3.3). wgpu falls back to GL when no Vulkan / Metal / D3D12 adapter exists
//!   (`gpu_ctx::instance`), or with `WGPU_BACKEND=gl`.
//!
//! The test fails on any cell that is not `ok`, except the [`EXPECTED`] ones: compute shaders
//! (created only when the adapter has `DownlevelFlags::COMPUTE_SHADERS`) and the vertex-stage
//! storage buffer of the skinned shaders, which GLSL ES 3.00 and GLSL 3.30 cannot express (see
//! docs/PLAN.md, "Shader backend compatibility"). `FARUST_SHADER_TABLE=1` prints the table.
//! A second test counts the `ShaderSource::Wgsl` call sites, so a new shader must join the list.
//!
//! Only translation is checked here: no driver compiles the HLSL / MSL / GLSL text.

use naga::back::{glsl, hlsl, msl, spv};
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{AddressSpace, Module, ResourceBinding, ShaderStage, TypeInner};

/// Every WGSL source the renderer creates a shader module from, by name. Variants: shadow
/// receiver off / on (`ShadowQuality`), FA build looks on / off (`FARUST_BUILD_LOOKS`), the water
/// reflection pass of the terrain and unit shaders.
pub(crate) fn shipped_shaders() -> Vec<(String, String)> {
    use crate::viewer;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |name: &str, src: String| out.push((name.to_string(), src));
    push("scene", viewer::SHADER_WGSL.to_string());
    push("sky", viewer::SKY_SHADER_WGSL.to_string());
    push("water (legacy)", viewer::WATER_SHADER_WGSL.to_string());
    push("bubble shield (legacy)", viewer::SHIELD_SHADER_WGSL.to_string());
    push("vfx / particles (render)", viewer::VFX_SHADER_WGSL.to_string());
    push("bloom", viewer::BLOOM_SHADER_WGSL.to_string());
    push("tonemap", viewer::TONEMAP_SHADER_WGSL.to_string());
    push("fxaa", viewer::FXAA_SHADER_WGSL.to_string());
    push("hud", viewer::HUD_SHADER_WGSL.to_string());
    push("panel blur", viewer::PANEL_BLUR_SHADER_WGSL.to_string());
    push("menus / ui_kit", crate::ui_kit::UI_SHADER.to_string());
    for shadows in [false, true] {
        let tag = if shadows { "shadows on" } else { "shadows off" };
        let (t, i, d) = viewer::shadow_variant_sources(shadows);
        push(&format!("terrain, {tag}"), t.to_string());
        push(&format!("terrain water reflection, {tag}"), crate::water::reflection_variant(&t, 2));
        push(&format!("decals, {tag}"), d.to_string());
        // `scene_variant_sources` with the build looks off and on (it reads the env once).
        let base = crate::build_ghosts::placement_ghost_variant(&crate::construction_style::construction_variant(
            &crate::content_look::rim_variant(&crate::mesh_lod::dither_variant(&i)),
        ));
        let looks = crate::build_looks::build_look_variant(&base);
        for (src, look) in [(base, "build looks off"), (looks, "build looks on")] {
            push(&format!("units, {tag}, {look}"), src.clone());
            push(&format!("units water reflection, {tag}, {look}"), crate::water::reflection_variant(&src, 3));
        }
    }
    push("shadow casters", crate::shadows::CASTER_WGSL.replace("//LOD_DITHER//", crate::mesh_lod::DITHER_WGSL));
    push("water", crate::water::water2_source());
    push("water wakes", crate::water::WAKE_WGSL.to_string());
    push("shore waves", crate::shore_waves::SHORE_WAVE_WGSL.to_string());
    push("shield (FA bubble)", crate::shield_fx::SHIELD_FA_WGSL.to_string());
    push("shield (phase shell)", crate::shield_fx::PHASE_SHELL_WGSL.to_string());
    push("particles (GPU compute)", crate::gpu_particles::PARTICLE_WGSL.to_string());
    push("culling (GPU compute)", crate::gpu_cull::CULL_WGSL.to_string());
    out
}

/// The shading languages, as wgpu 24 configures naga for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    SpirV,
    Hlsl51,
    Msl21,
    GlslEs300,
    GlslEs310,
    Glsl330,
    Glsl450,
}

impl Target {
    pub(crate) const ALL: [Target; 7] = [
        Target::SpirV,
        Target::Hlsl51,
        Target::Msl21,
        Target::GlslEs300,
        Target::GlslEs310,
        Target::Glsl330,
        Target::Glsl450,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Target::SpirV => "SPIR-V 1.0",
            Target::Hlsl51 => "HLSL 5.1",
            Target::Msl21 => "MSL 2.1",
            Target::GlslEs300 => "GLSL ES 3.00",
            Target::GlslEs310 => "GLSL ES 3.10",
            Target::Glsl330 => "GLSL 3.30",
            Target::Glsl450 => "GLSL 4.50",
        }
    }

    fn glsl_version(self) -> Option<glsl::Version> {
        match self {
            Target::GlslEs300 => Some(glsl::Version::Embedded { version: 300, is_webgl: false }),
            Target::GlslEs310 => Some(glsl::Version::Embedded { version: 310, is_webgl: false }),
            Target::Glsl330 => Some(glsl::Version::Desktop(330)),
            Target::Glsl450 => Some(glsl::Version::Desktop(450)),
            _ => None,
        }
    }

    /// The validator capabilities wgpu-core derives for a device without optional features:
    /// the primary backends report `CUBE_ARRAY_TEXTURES` and `MULTISAMPLED_SHADING`; a GLES 3.x
    /// adapter may lack both.
    fn capabilities(self) -> Capabilities {
        if self.glsl_version().is_some() {
            Capabilities::empty()
        } else {
            Capabilities::CUBE_ARRAY_TEXTURES | Capabilities::MULTISAMPLED_SHADING
        }
    }
}

/// Resource class of a global, for the per-type slot counters wgpu's layouts assign.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Buffer { mutable: bool },
    Texture,
    Sampler,
}

/// The bound globals of `module` in declaration order.
fn bindings(module: &Module) -> Vec<(ResourceBinding, Class)> {
    let mut out = Vec::new();
    for (_, var) in module.global_variables.iter() {
        let Some(binding) = var.binding.clone() else { continue };
        let class = match module.types[var.ty].inner {
            TypeInner::Image { .. } => Class::Texture,
            TypeInner::Sampler { .. } => Class::Sampler,
            _ => match var.space {
                AddressSpace::Storage { access } => {
                    Class::Buffer { mutable: access.contains(naga::StorageAccess::STORE) }
                }
                _ => Class::Buffer { mutable: false },
            },
        };
        out.push((binding, class));
    }
    out
}

/// Translates `module` to `target`; `Err` carries naga's message (with the entry point for
/// per-entry-point writers).
fn translate(module: &Module, info: &ModuleInfo, target: Target) -> Result<(), String> {
    let binds = bindings(module);
    match target {
        Target::SpirV => {
            let options = spv::Options {
                lang_version: (1, 0),
                flags: spv::WriterFlags::LABEL_VARYINGS | spv::WriterFlags::FORCE_POINT_SIZE,
                capabilities: None,
                bounds_check_policies: naga::proc::BoundsCheckPolicies {
                    index: naga::proc::BoundsCheckPolicy::Restrict,
                    buffer: naga::proc::BoundsCheckPolicy::Restrict,
                    image_load: naga::proc::BoundsCheckPolicy::Restrict,
                    binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
                },
                ..spv::Options::default()
            };
            spv::write_vec(module, info, &options, None).map(drop).map_err(|e| format!("{e}"))
        }
        Target::Hlsl51 => {
            let mut map = hlsl::BindingMap::default();
            let (mut b, mut u, mut t, mut s) = (0, 0, 0, 0);
            for (rb, class) in &binds {
                let counter = match class {
                    Class::Buffer { mutable: true } => &mut u,
                    Class::Buffer { mutable: false } => &mut b,
                    Class::Texture => &mut t,
                    Class::Sampler => &mut s,
                };
                map.insert(
                    rb.clone(),
                    hlsl::BindTarget { space: rb.group as u8, register: *counter, binding_array_size: None },
                );
                *counter += 1;
            }
            let options = hlsl::Options {
                shader_model: hlsl::ShaderModel::V5_1,
                binding_map: map,
                fake_missing_bindings: false,
                special_constants_binding: Some(hlsl::BindTarget { space: 255, register: 0, binding_array_size: None }),
                push_constants_target: None,
                zero_initialize_workgroup_memory: true,
                restrict_indexing: true,
            };
            let mut out = String::new();
            hlsl::Writer::new(&mut out, &options).write(module, info, None).map(drop).map_err(|e| format!("{e}"))
        }
        Target::Msl21 => {
            let mut per_ep = msl::EntryPointResourceMap::default();
            for ep in &module.entry_points {
                let mut res = msl::EntryPointResources::default();
                let (mut buffers, mut textures, mut samplers) = (0u8, 0u8, 0u8);
                for (rb, class) in &binds {
                    let mut bt = msl::BindTarget::default();
                    match class {
                        Class::Buffer { mutable } => {
                            bt.buffer = Some(buffers);
                            bt.mutable = *mutable;
                            buffers += 1;
                        }
                        Class::Texture => {
                            bt.texture = Some(textures);
                            textures += 1;
                        }
                        Class::Sampler => {
                            bt.sampler = Some(msl::BindSamplerTarget::Resource(samplers));
                            samplers += 1;
                        }
                    }
                    res.resources.insert(rb.clone(), bt);
                }
                res.sizes_buffer = Some(buffers);
                per_ep.insert(ep.name.clone(), res);
            }
            let options = msl::Options {
                lang_version: (2, 1),
                per_entry_point_map: per_ep,
                fake_missing_bindings: false,
                ..msl::Options::default()
            };
            let pipeline = msl::PipelineOptions { allow_and_force_point_size: false, ..Default::default() };
            let (_, ti) = msl::write_string(module, info, &options, &pipeline).map_err(|e| format!("{e}"))?;
            for (ep, r) in module.entry_points.iter().zip(ti.entry_point_names) {
                r.map_err(|e| format!("{}: {e}", ep.name))?;
            }
            Ok(())
        }
        _ => {
            let version = target.glsl_version().expect("GLSL target");
            let mut map = glsl::BindingMap::default();
            let (mut b, mut sb, mut t) = (0u8, 0u8, 0u8);
            for (rb, class) in &binds {
                let slot = match class {
                    Class::Buffer { mutable: true } => &mut sb,
                    Class::Buffer { mutable: false } => &mut b,
                    Class::Texture | Class::Sampler => &mut t,
                };
                map.insert(rb.clone(), *slot);
                *slot += 1;
            }
            let options = glsl::Options {
                version,
                writer_flags: glsl::WriterFlags::ADJUST_COORDINATE_SPACE | glsl::WriterFlags::FORCE_POINT_SIZE,
                binding_map: map,
                zero_initialize_workgroup_memory: true,
            };
            let policies = naga::proc::BoundsCheckPolicies::default();
            for ep in &module.entry_points {
                let pipeline =
                    glsl::PipelineOptions { shader_stage: ep.stage, entry_point: ep.name.clone(), multiview: None };
                let mut out = String::new();
                glsl::Writer::new(&mut out, module, info, &options, &pipeline, policies)
                    .and_then(|mut w| w.write())
                    .map_err(|e| format!("{}: {e}", ep.name))?;
            }
            Ok(())
        }
    }
}

/// One cell of the table: `Ok(())` or naga's parse / validation / translation error.
pub(crate) fn check(src: &str, target: Target) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| format!("parse: {}", e.emit_to_string(src)))?;
    let info = Validator::new(ValidationFlags::all(), target.capabilities())
        .validate(&module)
        .map_err(|e| format!("validation: {}", e.emit_to_string(src)))?;
    translate(&module, &info, target)
}

/// Whether the module has a compute entry point.
fn is_compute(src: &str) -> bool {
    naga::front::wgsl::parse_str(src)
        .map(|m| m.entry_points.iter().any(|ep| ep.stage == ShaderStage::Compute))
        .unwrap_or(false)
}

/// Cells that cannot translate by design, with the reason and the runtime guard.
/// `(shader name prefix, target, reason)`.
pub(crate) const EXPECTED: &[(&str, Target, &str)] = &[
    ("units, ", Target::GlslEs300, SKIN),
    ("units, ", Target::Glsl330, SKIN),
    ("units water reflection, ", Target::GlslEs300, SKIN),
    ("units water reflection, ", Target::Glsl330, SKIN),
    ("shadow casters", Target::GlslEs300, SKIN),
    ("shadow casters", Target::Glsl330, SKIN),
    ("shield (phase shell)", Target::GlslEs300, SKIN),
    ("shield (phase shell)", Target::Glsl330, SKIN),
    ("particles (GPU compute)", Target::GlslEs300, COMPUTE),
    ("particles (GPU compute)", Target::Glsl330, COMPUTE),
    ("culling (GPU compute)", Target::GlslEs300, COMPUTE),
    ("culling (GPU compute)", Target::Glsl330, COMPUTE),
];

/// Skinned vertex shaders read the bone matrices from a storage buffer, which needs GLSL ES
/// 3.10 / GLSL 4.30. An adapter below that also misses the storage-buffer limits the renderer
/// requests (`Limits::default()`), so device creation fails before any shader is built.
const SKIN: &str = "vertex storage buffer (bones) needs ES 3.10 / GL 4.30";

/// Compute shaders need GLSL ES 3.10 / GLSL 4.30; both pipelines are created only when the
/// adapter reports `DownlevelFlags::COMPUTE_SHADERS` (CPU particles / CPU culling otherwise).
const COMPUTE: &str = "compute needs ES 3.10 / GL 4.30; gated, CPU fallback";

fn expected(name: &str, target: Target) -> Option<&'static str> {
    EXPECTED.iter().find(|(p, t, _)| name.starts_with(p) && *t == target).map(|(_, _, r)| *r)
}

/// One table row: the result per target.
pub(crate) type Row = Vec<(Target, Result<(), String>)>;

/// The whole table: `(shader, row)`.
pub(crate) fn table() -> Vec<(String, Row)> {
    shipped_shaders()
        .into_iter()
        .map(|(name, src)| {
            let row = Target::ALL.iter().map(|&t| (t, check(&src, t))).collect();
            (name, row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shipped shader variant validates and translates to every backend language, except
    /// the cells in [`EXPECTED`] (which must still fail, so the list stays exact).
    #[test]
    fn every_shader_translates_to_every_backend() {
        let table = table();
        let print = std::env::var_os("FARUST_SHADER_TABLE").is_some();
        let mut bad = Vec::new();
        if print {
            let head: Vec<&str> = Target::ALL.iter().map(|t| t.label()).collect();
            println!("| shader | {} |", head.join(" | "));
        }
        for (name, row) in &table {
            let mut cells = Vec::new();
            for (target, r) in row {
                let exp = expected(name, *target);
                cells.push(match (r, exp) {
                    (Ok(()), None) => "ok".to_string(),
                    (Ok(()), Some(_)) => {
                        bad.push(format!("{name} / {}: translates now; drop it from EXPECTED", target.label()));
                        "ok (unexpected)".to_string()
                    }
                    (Err(_), Some(why)) => format!("n/a: {why}"),
                    (Err(e), None) => {
                        bad.push(format!("{name} / {}: {e}", target.label()));
                        format!("ERROR: {}", e.lines().next().unwrap_or(""))
                    }
                });
            }
            if print {
                println!("| {name} | {} |", cells.join(" | "));
            }
        }
        assert!(table.len() >= 30, "inventory shrank: {} shaders", table.len());
        assert!(bad.is_empty(), "{} cell(s) fail:\n{}", bad.len(), bad.join("\n\n"));
    }

    /// No shipped WGSL function returns an array. naga's HLSL backend miscompiles that
    /// (`float2 f(...)` returning a `float2[3]` value): naga translation succeeds on every
    /// backend, but FXC rejects the HLSL with X3017, so every DX12 render path fails at
    /// startup (SEB-115: the `shield_fx` `impact_uv` array return killed the shield
    /// pipelines; the invalid encoder then failed the submit and the frame wait panicked
    /// in `Device::poll`). Structural check: no driver compiles the HLSL here.
    #[test]
    fn no_shader_returns_array() {
        let mut bad = Vec::new();
        for (name, src) in super::shipped_shaders() {
            let module = naga::front::wgsl::parse_str(&src).expect("parse");
            let mut check = |fn_name: &str, fun: &naga::Function| {
                let returns_array = fun
                    .result
                    .as_ref()
                    .map(|r| &module.types[r.ty])
                    .is_some_and(|ty| matches!(ty.inner, TypeInner::Array { .. }));
                if returns_array {
                    bad.push(format!("{name}: `{fn_name}` returns an array"));
                }
            };
            for (_, fun) in module.functions.iter() {
                check(fun.name.as_deref().unwrap_or("?"), fun);
            }
            for ep in &module.entry_points {
                check(&ep.name, &ep.function);
            }
        }
        assert!(bad.is_empty(), "array-returning WGSL (FXC X3017 on DX12):\n{}", bad.join("\n"));
    }

    /// Every `create_shader_module` call site in the renderer, by file. A new WGSL shader (or a
    /// new call site) changes these counts: add its sources to [`shipped_shaders`], then the
    /// count here.
    #[test]
    fn inventory_covers_every_shader_module_call_site() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("shader_compat.rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    let n = text.matches("ShaderSource::Wgsl(").count();
                    if n > 0 {
                        found.push((p.strip_prefix(&dir).unwrap().display().to_string(), n));
                    }
                }
            }
        }
        found.sort();
        let want: Vec<(String, usize)> = [
            ("gpu_cull.rs", 1),
            ("gpu_particles.rs", 1),
            ("shadows.rs", 1),
            ("shield_fx.rs", 2),
            ("ui_kit.rs", 1),
            ("viewer.rs", 14),
            ("water.rs", 1),
        ]
        .iter()
        .map(|(f, n)| (f.to_string(), *n))
        .collect();
        assert_eq!(found, want, "shader module call sites changed: update shipped_shaders() and this list");
    }

    /// The compute shaders are exactly the GPU particle pool and the GPU culling pass (both
    /// gated on `DownlevelFlags::COMPUTE_SHADERS` with a CPU fallback).
    #[test]
    fn only_the_gated_paths_use_compute() {
        let compute: Vec<String> =
            shipped_shaders().into_iter().filter(|(_, s)| is_compute(s)).map(|(n, _)| n).collect();
        assert_eq!(compute, ["particles (GPU compute)", "culling (GPU compute)"]);
    }
}
