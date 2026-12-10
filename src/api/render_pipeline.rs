use std::collections::BTreeMap;

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;
use serde_json::json;

#[cfg(target_arch = "wasm32")]
use crate::api::gpu::blocking;

use crate::{
    api::{
        bind_group_layout::BindGroupLayoutEntry, device::DeviceEntry,
        pipeline_layout::PipelineLayoutEntry, shader_module::ShaderModuleEntry,
    },
    convert::parse,
    error::{NativeError, guard, in_pipeline_scopes},
    registry::{self, Id},
};

#[derive(Clone)]
pub struct RenderPipelineEntry {
    pub pipeline: wgpu::RenderPipeline,
    pub device: Id,
    pub(crate) slots: VertexSlots,
}

// wgpu-core 29 moves the vertex buffer layouts after one without attributes down a slot, without saying so (#9351,
// fixed in 30): such a layout is left out, and the slots are renumbered here. Empty when no slot moves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VertexSlots(Vec<Option<u32>>);

impl VertexSlots {
    fn new(buffers: &[Option<VertexBufferLayout>]) -> Self {
        let mut used = 0;
        let slots: Vec<Option<u32>> = buffers
            .iter()
            .map(|layout| {
                let reads = layout.as_ref().is_some_and(|l| !l.attributes.is_empty());
                reads.then(|| {
                    used += 1;
                    used - 1
                })
            })
            .collect();
        let moved = (0..)
            .zip(&slots)
            .any(|(i, at)| at.is_some_and(|at| at != i));
        Self(if moved { slots } else { Vec::new() })
    }

    pub(crate) fn wgpu_slot(&self, slot: u32) -> Option<u32> {
        match self.0.get(slot as usize) {
            Some(at) => *at,
            None => Some(slot),
        }
    }
}

impl RenderPipelineEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<RenderPipelineEntry>(id).ok()
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum LayoutRef {
    Auto(String),
    Layout(Id),
}

impl LayoutRef {
    pub(crate) fn resolve(&self) -> Result<Option<wgpu::PipelineLayout>, NativeError> {
        match self {
            LayoutRef::Auto(s) if s == "auto" => Ok(None),
            LayoutRef::Auto(s) => Err(NativeError::type_error(format!(
                "layout: '{s}' is not \"auto\" or a GPUPipelineLayout"
            ))),
            LayoutRef::Layout(id) => Ok(Some(registry::get::<PipelineLayoutEntry>(*id)?.layout)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Stage {
    pub(crate) module: Id,
    pub(crate) entry_point: Option<String>,
    #[serde(default)]
    pub(crate) constants: BTreeMap<String, f64>,
}

pub(crate) type ResolvedStage<'a> = (wgpu::ShaderModule, Vec<(&'a str, f64)>);

impl Stage {
    pub(crate) fn resolve(&self) -> Result<ResolvedStage<'_>, NativeError> {
        let module = registry::get::<ShaderModuleEntry>(self.module)?.module;
        Ok((module, self.constants()))
    }

    pub(crate) fn constants(&self) -> Vec<(&str, f64)> {
        self.constants
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VertexAttribute {
    format: wgpu::VertexFormat,
    offset: u64,
    shader_location: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VertexBufferLayout {
    array_stride: u64,
    #[serde(default)]
    step_mode: wgpu::VertexStepMode,
    attributes: Vec<VertexAttribute>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VertexState {
    #[serde(flatten)]
    stage: Stage,
    #[serde(default)]
    buffers: Vec<Option<VertexBufferLayout>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum CullMode {
    #[default]
    None,
    Front,
    Back,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrimitiveState {
    #[serde(default)]
    topology: wgpu::PrimitiveTopology,
    strip_index_format: Option<wgpu::IndexFormat>,
    #[serde(default)]
    front_face: wgpu::FrontFace,
    #[serde(default)]
    cull_mode: CullMode,
    #[serde(default)]
    unclipped_depth: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StencilFaceState {
    #[serde(default = "always")]
    compare: wgpu::CompareFunction,
    #[serde(default)]
    fail_op: wgpu::StencilOperation,
    #[serde(default)]
    depth_fail_op: wgpu::StencilOperation,
    #[serde(default)]
    pass_op: wgpu::StencilOperation,
}

impl Default for StencilFaceState {
    fn default() -> Self {
        Self {
            compare: wgpu::CompareFunction::Always,
            fail_op: Default::default(),
            depth_fail_op: Default::default(),
            pass_op: Default::default(),
        }
    }
}

fn always() -> wgpu::CompareFunction {
    wgpu::CompareFunction::Always
}

fn all_bits() -> u32 {
    u32::MAX
}

impl StencilFaceState {
    fn to_wgpu(&self) -> wgpu::StencilFaceState {
        wgpu::StencilFaceState {
            compare: self.compare,
            fail_op: self.fail_op,
            depth_fail_op: self.depth_fail_op,
            pass_op: self.pass_op,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DepthStencilState {
    format: wgpu::TextureFormat,
    depth_write_enabled: Option<bool>,
    depth_compare: Option<wgpu::CompareFunction>,
    #[serde(default)]
    stencil_front: StencilFaceState,
    #[serde(default)]
    stencil_back: StencilFaceState,
    #[serde(default = "all_bits")]
    stencil_read_mask: u32,
    #[serde(default = "all_bits")]
    stencil_write_mask: u32,
    #[serde(default)]
    depth_bias: i32,
    #[serde(default)]
    depth_bias_slope_scale: f32,
    #[serde(default)]
    depth_bias_clamp: f32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MultisampleState {
    #[serde(default = "one")]
    count: u32,
    #[serde(default = "all_bits")]
    mask: u32,
    #[serde(default)]
    alpha_to_coverage_enabled: bool,
}

impl Default for MultisampleState {
    fn default() -> Self {
        Self {
            count: 1,
            mask: u32::MAX,
            alpha_to_coverage_enabled: false,
        }
    }
}

fn one() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlendComponent {
    #[serde(default)]
    operation: wgpu::BlendOperation,
    #[serde(default = "blend_one")]
    src_factor: wgpu::BlendFactor,
    #[serde(default = "blend_zero")]
    dst_factor: wgpu::BlendFactor,
}

fn blend_one() -> wgpu::BlendFactor {
    wgpu::BlendFactor::One
}

fn blend_zero() -> wgpu::BlendFactor {
    wgpu::BlendFactor::Zero
}

impl BlendComponent {
    fn to_wgpu(&self) -> wgpu::BlendComponent {
        wgpu::BlendComponent {
            src_factor: self.src_factor,
            dst_factor: self.dst_factor,
            operation: self.operation,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlendState {
    color: BlendComponent,
    alpha: BlendComponent,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ColorTargetState {
    format: wgpu::TextureFormat,
    blend: Option<BlendState>,
    #[serde(default = "all_colors")]
    write_mask: u32,
}

fn all_colors() -> u32 {
    0xf
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FragmentState {
    #[serde(flatten)]
    stage: Stage,
    targets: Vec<Option<ColorTargetState>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderPipelineDescriptor {
    #[serde(default)]
    label: String,
    layout: LayoutRef,
    vertex: VertexState,
    #[serde(default)]
    primitive: PrimitiveState,
    depth_stencil: Option<DepthStencilState>,
    #[serde(default)]
    multisample: MultisampleState,
    fragment: Option<FragmentState>,
}

struct Prepared {
    device: wgpu::Device,
    desc: RenderPipelineDescriptor,
    layout: Option<wgpu::PipelineLayout>,
    vertex_module: wgpu::ShaderModule,
    fragment_module: Option<wgpu::ShaderModule>,
    slots: VertexSlots,
}

fn prepare(device: u32, descriptor: JsonValue) -> Result<Prepared, NativeError> {
    let entry = DeviceEntry::get(device)?;
    let desc: RenderPipelineDescriptor = parse("GPURenderPipelineDescriptor", descriptor)?;
    let layout = desc.layout.resolve()?;
    let vertex_module = desc.vertex.stage.resolve()?.0;
    let fragment_module = match &desc.fragment {
        Some(f) => Some(f.stage.resolve()?.0),
        None => None,
    };
    Ok(Prepared {
        device: entry.device.clone(),
        slots: VertexSlots::new(&desc.vertex.buffers),
        desc,
        layout,
        vertex_module,
        fragment_module,
    })
}

impl Prepared {
    fn build(&self) -> wgpu::RenderPipeline {
        let desc = &self.desc;
        let layout = &self.layout;
        let vertex_module = &self.vertex_module;
        let vertex_constants = desc.vertex.stage.constants();
        let attributes: Vec<Vec<wgpu::VertexAttribute>> = desc
            .vertex
            .buffers
            .iter()
            .map(|b| {
                b.as_ref().map_or_else(Vec::new, |b| {
                    b.attributes
                        .iter()
                        .map(|a| wgpu::VertexAttribute {
                            format: a.format,
                            offset: a.offset,
                            shader_location: a.shader_location,
                        })
                        .collect()
                })
            })
            .collect();
        let buffers: Vec<wgpu::VertexBufferLayout<'_>> = desc
            .vertex
            .buffers
            .iter()
            .zip(&attributes)
            .zip(0..)
            .filter(|(_, slot)| self.slots.wgpu_slot(*slot).is_some())
            .map(|((b, attributes), _)| wgpu::VertexBufferLayout {
                array_stride: b.as_ref().map_or(0, |b| b.array_stride),
                step_mode: b
                    .as_ref()
                    .map_or(wgpu::VertexStepMode::Vertex, |b| b.step_mode),
                attributes,
            })
            .collect();
        let fragment = desc
            .fragment
            .as_ref()
            .zip(self.fragment_module.as_ref())
            .map(|(f, module)| ((module, f.stage.constants()), f));
        let targets: Vec<Option<wgpu::ColorTargetState>> = fragment
            .as_ref()
            .map(|(_, f)| {
                f.targets
                    .iter()
                    .map(|t| {
                        t.as_ref().map(|t| wgpu::ColorTargetState {
                            format: t.format,
                            blend: t.blend.as_ref().map(|b| wgpu::BlendState {
                                color: b.color.to_wgpu(),
                                alpha: b.alpha.to_wgpu(),
                            }),
                            write_mask: wgpu::ColorWrites::from_bits_truncate(t.write_mask),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let primitive = &desc.primitive;
        self.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                layout: layout.as_ref(),
                vertex: wgpu::VertexState {
                    module: vertex_module,
                    entry_point: desc.vertex.stage.entry_point.as_deref(),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &vertex_constants,
                        zero_initialize_workgroup_memory: true,
                    },
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: primitive.topology,
                    strip_index_format: primitive.strip_index_format,
                    front_face: primitive.front_face,
                    cull_mode: match primitive.cull_mode {
                        CullMode::None => None,
                        CullMode::Front => Some(wgpu::Face::Front),
                        CullMode::Back => Some(wgpu::Face::Back),
                    },
                    unclipped_depth: primitive.unclipped_depth,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: desc
                    .depth_stencil
                    .as_ref()
                    .map(|d| wgpu::DepthStencilState {
                        format: d.format,
                        depth_write_enabled: d.depth_write_enabled,
                        depth_compare: d.depth_compare,
                        stencil: wgpu::StencilState {
                            front: d.stencil_front.to_wgpu(),
                            back: d.stencil_back.to_wgpu(),
                            read_mask: d.stencil_read_mask,
                            write_mask: d.stencil_write_mask,
                        },
                        bias: wgpu::DepthBiasState {
                            constant: d.depth_bias,
                            slope_scale: d.depth_bias_slope_scale,
                            clamp: d.depth_bias_clamp,
                        },
                    }),
                multisample: wgpu::MultisampleState {
                    count: desc.multisample.count,
                    mask: desc.multisample.mask as u64,
                    alpha_to_coverage_enabled: desc.multisample.alpha_to_coverage_enabled,
                },
                fragment: fragment
                    .as_ref()
                    .map(|((module, constants), f)| wgpu::FragmentState {
                        module,
                        entry_point: f.stage.entry_point.as_deref(),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants,
                            zero_initialize_workgroup_memory: true,
                        },
                        targets: &targets,
                    }),
                multiview_mask: None,
                cache: None,
            })
    }
}

#[module]
pub struct WgpuRenderPipeline;

#[module]
impl WgpuRenderPipeline {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let prepared = prepare(device, descriptor)?;
            let pipeline = prepared.build();
            Ok(registry::insert(RenderPipelineEntry {
                pipeline,
                device,
                slots: prepared.slots,
            }))
        })
    }

    pub async fn create_async(device: u32, descriptor: JsonValue) -> Result<JsonValue, String> {
        let prepared = guard(|| prepare(device, descriptor))?;
        let slots = prepared.slots.clone();
        let compiled = blocking(move || in_pipeline_scopes(&prepared.device, || prepared.build()))
            .await
            .map_err(|e| NativeError::operation(format!("createRenderPipelineAsync: {e}")))?;
        Ok(match compiled {
            Ok(pipeline) => {
                json!({ "id": registry::insert(RenderPipelineEntry { pipeline, device, slots }) })
            }
            Err(error) => error.to_json(),
        })
    }

    pub fn get_bind_group_layout(pipeline: u32, index: u32) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<RenderPipelineEntry>(pipeline)?;
            let layout = entry.pipeline.get_bind_group_layout(index);
            Ok(registry::insert(BindGroupLayoutEntry {
                layout,
                device: entry.device,
                valid: true,
            }))
        })
    }
}
