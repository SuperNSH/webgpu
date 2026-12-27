use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        buffer::BufferEntry, command_buffer::CommandBufferEntry, device::DeviceEntry,
        query_set::QuerySetEntry, render_pass_encoder::RenderPassEntry, texture::TextureEntry,
        texture_view::TextureViewEntry,
    },
    convert::{
        Dict, FromJson, Label, TexelCopyBufferInfo, TexelCopyTextureInfo, read, unknown_variant,
    },
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncoderState {
    Open,
    Locked,
    Ended,
}

pub struct CommandEncoderEntry {
    pub encoder: Option<wgpu::CommandEncoder>,
    pub device: Id,
    pub(crate) state: EncoderState,
    pub(crate) invalid: Option<String>,
}

pub(crate) fn enforce_u64(name: &str, value: f64) -> Result<u64, NativeError> {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if !value.is_finite() || value.trunc() < 0.0 || value.trunc() > MAX_SAFE {
        return Err(NativeError::type_error(format!(
            "{name} ({value}) is outside the range of an unsigned long long"
        )));
    }
    Ok(value.trunc() as u64)
}

pub(crate) fn label(label: &str) -> Option<&str> {
    Some(label).filter(|l| !l.is_empty())
}

fn admit<R>(
    id: Id,
    what: &str,
    if_open: impl FnOnce(&mut CommandEncoderEntry) -> R,
) -> Result<(Id, Option<R>), NativeError> {
    let (device, state, out) = registry::with_mut::<CommandEncoderEntry, _>(id, |e| {
        let out = match e.state {
            EncoderState::Open => Some(if_open(e)),
            EncoderState::Locked => {
                e.invalid
                    .get_or_insert_with(|| format!("{what} was called while a pass was open"));
                None
            }
            EncoderState::Ended => None,
        };
        (e.device, e.state, out)
    })?;
    if state == EncoderState::Ended {
        DeviceEntry::get(device)?.report(
            GpuErrorKind::Validation,
            format!("{what}: the command encoder is finished"),
        );
    }
    Ok((device, out))
}

pub(crate) fn with_encoder<R>(
    id: Id,
    what: &str,
    f: impl FnOnce(&mut wgpu::CommandEncoder) -> R,
) -> Result<Option<R>, NativeError> {
    let (_, out) = admit(id, what, |e| e.encoder.as_mut().map(f))?;
    Ok(out.flatten())
}

pub(crate) fn lock(id: Id, what: &str) -> Result<(Id, bool), NativeError> {
    let (device, locked) = admit(id, what, |e| e.state = EncoderState::Locked)?;
    Ok((device, locked.is_some()))
}

pub(crate) fn unlock(
    id: Id,
    error: Option<String>,
    replay: impl FnOnce(&mut wgpu::CommandEncoder),
) -> Result<(), NativeError> {
    registry::with_mut::<CommandEncoderEntry, _>(id, |e| {
        if e.state != EncoderState::Locked {
            return;
        }
        e.state = EncoderState::Open;
        if let Some(reason) = error {
            e.invalid.get_or_insert(reason);
            return;
        }
        if e.invalid.is_none()
            && let Some(encoder) = e.encoder.as_mut()
        {
            replay(encoder);
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadOp {
    Load,
    Clear,
}

impl FromJson<'_> for LoadOp {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match <&str>::from_json(value)? {
            "load" => Ok(Self::Load),
            "clear" => Ok(Self::Clear),
            other => Err(unknown_variant(other, &["load", "clear"])),
        }
    }
}

struct ColorAttachment {
    view: Id,
    depth_slice: Option<u32>,
    resolve_target: Option<Id>,
    clear_value: Option<wgpu::Color>,
    load_op: LoadOp,
    store_op: wgpu::StoreOp,
}

impl FromJson<'_> for ColorAttachment {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            view: d.req("view")?,
            depth_slice: d.opt("depthSlice")?,
            resolve_target: d.opt("resolveTarget")?,
            clear_value: d.opt("clearValue")?,
            load_op: d.req("loadOp")?,
            store_op: d.req("storeOp")?,
        })
    }
}

struct DepthStencilAttachment {
    view: Id,
    depth_clear_value: Option<f32>,
    depth_load_op: Option<LoadOp>,
    depth_store_op: Option<wgpu::StoreOp>,
    depth_read_only: bool,
    stencil_clear_value: u32,
    stencil_load_op: Option<LoadOp>,
    stencil_store_op: Option<wgpu::StoreOp>,
    stencil_read_only: bool,
}

impl FromJson<'_> for DepthStencilAttachment {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            view: d.req("view")?,
            depth_clear_value: d.opt("depthClearValue")?,
            depth_load_op: d.opt("depthLoadOp")?,
            depth_store_op: d.opt("depthStoreOp")?,
            depth_read_only: d.or("depthReadOnly", false)?,
            stencil_clear_value: d.or("stencilClearValue", 0)?,
            stencil_load_op: d.opt("stencilLoadOp")?,
            stencil_store_op: d.opt("stencilStoreOp")?,
            stencil_read_only: d.or("stencilReadOnly", false)?,
        })
    }
}

pub(crate) struct TimestampWrites {
    query_set: Id,
    beginning_of_pass_write_index: Option<u32>,
    end_of_pass_write_index: Option<u32>,
}

impl FromJson<'_> for TimestampWrites {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            query_set: d.req("querySet")?,
            beginning_of_pass_write_index: d.opt("beginningOfPassWriteIndex")?,
            end_of_pass_write_index: d.opt("endOfPassWriteIndex")?,
        })
    }
}

pub(crate) fn query_set_problem(set: &QuerySetEntry, ty: &str, what: &str) -> Option<String> {
    let right_type = match ty {
        "occlusion" => matches!(set.ty, wgpu::QueryType::Occlusion),
        _ => matches!(set.ty, wgpu::QueryType::Timestamp),
    };
    if !set.valid {
        Some(format!("{what}: the query set is invalid"))
    } else if set.destroyed() {
        Some(format!("{what}: the query set is destroyed"))
    } else if !right_type {
        Some(format!("{what}: the query set is not of type \"{ty}\""))
    } else {
        None
    }
}

pub(crate) struct OwnedTimestampWrites {
    pub(crate) query_set: wgpu::QuerySet,
    pub(crate) beginning: Option<u32>,
    pub(crate) end: Option<u32>,
}

fn timestamp_writes_of(
    ts: &TimestampWrites,
    set: QuerySetEntry,
) -> (OwnedTimestampWrites, Option<String>) {
    let problem = query_set_problem(&set, "timestamp", "timestampWrites");
    (
        OwnedTimestampWrites {
            query_set: set.query_set,
            beginning: ts.beginning_of_pass_write_index,
            end: ts.end_of_pass_write_index,
        },
        problem,
    )
}

impl TimestampWrites {
    pub(crate) fn resolve(&self) -> Result<(OwnedTimestampWrites, Option<String>), NativeError> {
        Ok(timestamp_writes_of(
            self,
            registry::get::<QuerySetEntry>(self.query_set)?,
        ))
    }
}

struct RenderPassDescriptor<'a> {
    label: &'a str,
    color_attachments: &'a [JsonValue],
    depth_stencil_attachment: Option<DepthStencilAttachment>,
    occlusion_query_set: Option<Id>,
    timestamp_writes: Option<TimestampWrites>,
    max_draw_count: Option<u64>,
}

impl<'a> FromJson<'a> for RenderPassDescriptor<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        let max_draw_count: Option<f64> = d.opt("maxDrawCount")?;
        Ok(Self {
            max_draw_count: max_draw_count.map(|n| n as u64),
            label: d.or("label", "")?,
            color_attachments: d.req("colorAttachments")?,
            depth_stencil_attachment: d.opt("depthStencilAttachment")?,
            occlusion_query_set: d.opt("occlusionQuerySet")?,
            timestamp_writes: d.opt("timestampWrites")?,
        })
    }
}

struct ComputePassDescriptor<'a> {
    label: &'a str,
    timestamp_writes: Option<TimestampWrites>,
}

impl<'a> FromJson<'a> for ComputePassDescriptor<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            label: d.or("label", "")?,
            timestamp_writes: d.opt("timestampWrites")?,
        })
    }
}

pub(crate) struct OwnedColorAttachment {
    view: wgpu::TextureView,
    depth_slice: Option<u32>,
    resolve_target: Option<wgpu::TextureView>,
    ops: wgpu::Operations<wgpu::Color>,
}

pub(crate) struct OwnedDepthStencil {
    view: wgpu::TextureView,
    depth_ops: Option<wgpu::Operations<f32>>,
    stencil_ops: Option<wgpu::Operations<u32>>,
}

const DEFAULT_MAX_DRAW_COUNT: u64 = 50_000_000;

pub(crate) struct OwnedRenderPass {
    label: String,
    pub(crate) max_draw_count: u64,
    colors: SmallVec<[Option<OwnedColorAttachment>; 4]>,
    depth_stencil: Option<OwnedDepthStencil>,
    pub(crate) occlusion: Option<QuerySetEntry>,
    timestamp_writes: Option<OwnedTimestampWrites>,
}

impl OwnedRenderPass {
    pub(crate) fn empty() -> Self {
        Self {
            label: String::new(),
            max_draw_count: DEFAULT_MAX_DRAW_COUNT,
            colors: SmallVec::new(),
            depth_stencil: None,
            occlusion: None,
            timestamp_writes: None,
        }
    }

    pub(crate) fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        f: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) {
        let colors: SmallVec<[Option<wgpu::RenderPassColorAttachment<'_>>; 4]> = self
            .colors
            .iter()
            .map(|c| {
                c.as_ref().map(|c| wgpu::RenderPassColorAttachment {
                    view: &c.view,
                    depth_slice: c.depth_slice,
                    resolve_target: c.resolve_target.as_ref(),
                    ops: c.ops,
                })
            })
            .collect();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: label(&self.label),
            color_attachments: &colors,
            depth_stencil_attachment: self.depth_stencil.as_ref().map(|d| {
                wgpu::RenderPassDepthStencilAttachment {
                    view: &d.view,
                    depth_ops: d.depth_ops,
                    stencil_ops: d.stencil_ops,
                }
            }),
            timestamp_writes: self.timestamp_writes.as_ref().map(|t| {
                wgpu::RenderPassTimestampWrites {
                    query_set: &t.query_set,
                    beginning_of_pass_write_index: t.beginning,
                    end_of_pass_write_index: t.end,
                }
            }),
            occlusion_query_set: self.occlusion.as_ref().map(|o| &o.query_set),
            multiview_mask: None,
        });
        f(&mut pass);
    }
}

pub(crate) struct OwnedComputePass {
    label: String,
    timestamp_writes: Option<OwnedTimestampWrites>,
}

impl OwnedComputePass {
    pub(crate) fn run(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        f: impl FnOnce(&mut wgpu::ComputePass<'_>),
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: label(&self.label),
            timestamp_writes: self.timestamp_writes.as_ref().map(|t| {
                wgpu::ComputePassTimestampWrites {
                    query_set: &t.query_set,
                    beginning_of_pass_write_index: t.beginning,
                    end_of_pass_write_index: t.end,
                }
            }),
        });
        f(&mut pass);
    }
}

fn aspect_ops<V: Copy>(
    name: &str,
    has_aspect: bool,
    read_only: bool,
    load: Option<LoadOp>,
    store: Option<wgpu::StoreOp>,
    clear: Option<V>,
) -> Result<Option<wgpu::Operations<V>>, String> {
    if read_only || !has_aspect {
        if load.is_some() || store.is_some() {
            return Err(format!(
                "{name}LoadOp and {name}StoreOp must be absent for a read-only or missing {name} aspect"
            ));
        }
        return Ok(None);
    }
    let (Some(load), Some(store)) = (load, store) else {
        return Err(format!(
            "{name}LoadOp and {name}StoreOp are required for the {name} aspect"
        ));
    };
    let load = match load {
        LoadOp::Load => wgpu::LoadOp::Load,
        LoadOp::Clear => match clear {
            Some(v) => wgpu::LoadOp::Clear(v),
            None => return Err(format!("{name}ClearValue is required to clear")),
        },
    };
    Ok(Some(wgpu::Operations { load, store }))
}

impl RenderPassDescriptor<'_> {
    fn resolve(self) -> Result<(OwnedRenderPass, Option<String>), NativeError> {
        let mut parsed_colors: SmallVec<[Option<ColorAttachment>; 4]> =
            SmallVec::with_capacity(self.color_attachments.len());
        for a in self.color_attachments {
            parsed_colors.push(read("GPURenderPassColorAttachment", a)?);
        }
        let mut colors = SmallVec::with_capacity(parsed_colors.len());
        let mut depth_view = None;
        let mut missing_view = None;
        if parsed_colors.iter().any(Option::is_some) || self.depth_stencil_attachment.is_some() {
            let views = registry::read_table::<TextureViewEntry>();
            let lookup = |id| {
                views.get(id).map(|v| v.view.clone()).or_else(|| {
                    registry::read_table::<TextureEntry>()
                        .get(id)
                        .map(|t| t.texture.create_view(&Default::default()))
                })
            };
            for attachment in parsed_colors {
                let Some(a) = attachment else {
                    colors.push(None);
                    continue;
                };
                let Some(view) = lookup(a.view) else {
                    missing_view = Some(a.view);
                    break;
                };
                let resolve_target = match a.resolve_target {
                    None => None,
                    Some(id) => match lookup(id) {
                        Some(target) => Some(target),
                        None => {
                            missing_view = Some(id);
                            break;
                        }
                    },
                };
                colors.push(Some(OwnedColorAttachment {
                    view,
                    depth_slice: a.depth_slice,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: match a.load_op {
                            LoadOp::Clear => wgpu::LoadOp::Clear(
                                a.clear_value.unwrap_or(wgpu::Color::TRANSPARENT),
                            ),
                            LoadOp::Load => wgpu::LoadOp::Load,
                        },
                        store: a.store_op,
                    },
                }));
            }
            if missing_view.is_none()
                && let Some(d) = &self.depth_stencil_attachment
            {
                match lookup(d.view) {
                    Some(view) => depth_view = Some(view),
                    None => missing_view = Some(d.view),
                }
            }
            drop(views);
        } else {
            colors.resize_with(parsed_colors.len(), || None);
        }
        if let Some(id) = missing_view {
            return Err(registry::missing::<TextureViewEntry>(id));
        }
        let mut error = None;
        let depth_stencil = match (self.depth_stencil_attachment, depth_view) {
            (Some(d), Some(view)) => {
                let format = view.texture().format();
                if let Some(v) = d.depth_clear_value
                    && !(0.0..=1.0).contains(&v)
                {
                    error.get_or_insert(format!("depthClearValue {v} is outside [0, 1]"));
                }
                let depth_ops = aspect_ops(
                    "depth",
                    format.has_depth_aspect(),
                    d.depth_read_only,
                    d.depth_load_op,
                    d.depth_store_op,
                    d.depth_clear_value,
                );
                let stencil_ops = aspect_ops(
                    "stencil",
                    format.has_stencil_aspect(),
                    d.stencil_read_only,
                    d.stencil_load_op,
                    d.stencil_store_op,
                    Some(d.stencil_clear_value),
                );
                let depth_ops = depth_ops.unwrap_or_else(|e| {
                    error.get_or_insert(e);
                    None
                });
                let stencil_ops = stencil_ops.unwrap_or_else(|e| {
                    error.get_or_insert(e);
                    None
                });
                Some(OwnedDepthStencil {
                    view,
                    depth_ops,
                    stencil_ops,
                })
            }
            _ => None,
        };
        let (occlusion, timestamp_entry) =
            if self.occlusion_query_set.is_some() || self.timestamp_writes.is_some() {
                let queries = registry::read_table::<QuerySetEntry>();
                let mut missing_query = None;
                let occlusion = match self.occlusion_query_set {
                    None => None,
                    Some(id) => match queries.get(id) {
                        Some(entry) => Some(entry.clone()),
                        None => {
                            missing_query = Some(id);
                            None
                        }
                    },
                };
                let timestamp_entry = if missing_query.is_none() {
                    match self.timestamp_writes.as_ref() {
                        None => None,
                        Some(ts) => match queries.get(ts.query_set) {
                            Some(entry) => Some(entry.clone()),
                            None => {
                                missing_query = Some(ts.query_set);
                                None
                            }
                        },
                    }
                } else {
                    None
                };
                drop(queries);
                if let Some(id) = missing_query {
                    return Err(registry::missing::<QuerySetEntry>(id));
                }
                (occlusion, timestamp_entry)
            } else {
                (None, None)
            };
        if let Some(problem) = occlusion
            .as_ref()
            .and_then(|o| query_set_problem(o, "occlusion", "occlusionQuerySet"))
        {
            error.get_or_insert(problem);
        }
        let timestamp_writes =
            self.timestamp_writes
                .as_ref()
                .zip(timestamp_entry)
                .map(|(ts, set)| {
                    let (writes, problem) = timestamp_writes_of(ts, set);
                    if let Some(problem) = problem {
                        error.get_or_insert(problem);
                    }
                    writes
                });
        Ok((
            OwnedRenderPass {
                label: self.label.to_owned(),
                max_draw_count: self.max_draw_count.unwrap_or(DEFAULT_MAX_DRAW_COUNT),
                colors,
                depth_stencil,
                occlusion,
                timestamp_writes,
            },
            error,
        ))
    }
}

fn pair<T: registry::Entry, R>(
    first: Id,
    second: Id,
    clone: impl Fn(&T) -> R,
) -> Result<(R, R), NativeError> {
    let table = registry::read_table::<T>();
    let found = table
        .get(first)
        .map(|a| (clone(a), table.get(second).map(&clone)));
    drop(table);
    match found {
        None => Err(registry::missing::<T>(first)),
        Some((_, None)) => Err(registry::missing::<T>(second)),
        Some((a, Some(b))) => Ok((a, b)),
    }
}

fn buffer(id: Id) -> Result<wgpu::Buffer, NativeError> {
    registry::with(id, |b: &BufferEntry| b.buffer.clone())
}

fn texture(id: Id) -> Result<wgpu::Texture, NativeError> {
    registry::with(id, |t: &TextureEntry| t.texture.clone())
}

fn texture_info<'t>(
    info: &TexelCopyTextureInfo,
    texture: &'t wgpu::Texture,
) -> wgpu::TexelCopyTextureInfo<'t> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: info.mip_level,
        origin: info.origin,
        aspect: info.aspect,
    }
}

#[module]
pub struct WgpuCommandEncoder;

#[module]
impl WgpuCommandEncoder {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let Label(name) = read("GPUCommandEncoderDescriptor", &descriptor)?;
            Ok(open(&entry, name))
        })
    }

    pub fn create_labeled(device: u32, label: Option<String>) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            Ok(open(&entry, label.as_deref().unwrap_or("")))
        })
    }

    pub fn begin_render_pass(encoder: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let desc: RenderPassDescriptor = read("GPURenderPassDescriptor", &descriptor)?;
            let (target, invalid) = desc.resolve()?;
            let (device, valid) = lock(encoder, "beginRenderPass")?;
            let error = if valid {
                invalid
            } else {
                Some("the command encoder was not open when the pass began".to_owned())
            };
            Ok(registry::insert(RenderPassEntry::new(
                device, encoder, target, error,
            )))
        })
    }

    pub fn begin_compute_pass(encoder: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let desc: ComputePassDescriptor = read("GPUComputePassDescriptor", &descriptor)?;
            let (timestamp_writes, problem) =
                match desc.timestamp_writes.as_ref().map(TimestampWrites::resolve) {
                    None => (None, None),
                    Some(r) => {
                        let (w, p) = r?;
                        (Some(w), p)
                    }
                };
            let target = OwnedComputePass {
                label: desc.label.to_owned(),
                timestamp_writes,
            };
            let (device, valid) = lock(encoder, "beginComputePass")?;
            let error = if valid {
                problem
            } else {
                Some("the command encoder was not open when the pass began".to_owned())
            };
            Ok(registry::insert(
                crate::api::compute_pass_encoder::ComputePassEntry::new(
                    device, encoder, target, error,
                ),
            ))
        })
    }

    pub fn copy_buffer_to_buffer(
        encoder: u32,
        source: u32,
        source_offset: f64,
        destination: u32,
        destination_offset: f64,
        size: Option<f64>,
    ) -> Result<(), String> {
        guard(|| {
            let source_offset = enforce_u64("sourceOffset", source_offset)?;
            let destination_offset = enforce_u64("destinationOffset", destination_offset)?;
            let size = size.map(|s| enforce_u64("size", s)).transpose()?;
            let (src, dst) = pair::<BufferEntry, _>(source, destination, |b| b.buffer.clone())?;
            if let Some(reason) =
                buffer_copy_problem(&src, source_offset, &dst, destination_offset, size)
            {
                return invalidate_open(encoder, "copyBufferToBuffer", reason);
            }
            with_encoder(encoder, "copyBufferToBuffer", |e| {
                e.copy_buffer_to_buffer(&src, source_offset, &dst, destination_offset, size)
            })?;
            Ok(())
        })
    }

    pub fn copy_buffer_to_texture(
        encoder: u32,
        source: JsonValue,
        destination: JsonValue,
        copy_size: JsonValue,
    ) -> Result<(), String> {
        guard(|| {
            let source: TexelCopyBufferInfo = read("GPUTexelCopyBufferInfo", &source)?;
            let destination: TexelCopyTextureInfo = read("GPUTexelCopyTextureInfo", &destination)?;
            let size = read::<wgpu::Extent3d>("GPUExtent3D", &copy_size)?;
            let buf = buffer(source.buffer)?;
            let tex = texture(destination.texture)?;
            if let Some(reason) = row_alignment_problem(&source.layout) {
                return invalidate_open(encoder, "copyBufferToTexture", reason);
            }
            let dst = texture_info(&destination, &tex);
            with_encoder(encoder, "copyBufferToTexture", |e| {
                e.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buf,
                        layout: source.layout,
                    },
                    dst,
                    size,
                )
            })?;
            Ok(())
        })
    }

    pub fn copy_texture_to_buffer(
        encoder: u32,
        source: JsonValue,
        destination: JsonValue,
        copy_size: JsonValue,
    ) -> Result<(), String> {
        guard(|| {
            let source: TexelCopyTextureInfo = read("GPUTexelCopyTextureInfo", &source)?;
            let destination: TexelCopyBufferInfo = read("GPUTexelCopyBufferInfo", &destination)?;
            let size = read::<wgpu::Extent3d>("GPUExtent3D", &copy_size)?;
            let tex = texture(source.texture)?;
            let buf = buffer(destination.buffer)?;
            if let Some(reason) = row_alignment_problem(&destination.layout) {
                return invalidate_open(encoder, "copyTextureToBuffer", reason);
            }
            let src = texture_info(&source, &tex);
            with_encoder(encoder, "copyTextureToBuffer", |e| {
                e.copy_texture_to_buffer(
                    src,
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buf,
                        layout: destination.layout,
                    },
                    size,
                )
            })?;
            Ok(())
        })
    }

    pub fn copy_texture_to_texture(
        encoder: u32,
        source: JsonValue,
        destination: JsonValue,
        copy_size: JsonValue,
    ) -> Result<(), String> {
        guard(|| {
            let source: TexelCopyTextureInfo = read("GPUTexelCopyTextureInfo", &source)?;
            let destination: TexelCopyTextureInfo = read("GPUTexelCopyTextureInfo", &destination)?;
            let size = read::<wgpu::Extent3d>("GPUExtent3D", &copy_size)?;
            let (src_tex, dst_tex) =
                pair::<TextureEntry, _>(source.texture, destination.texture, |t| {
                    t.texture.clone()
                })?;
            let src = texture_info(&source, &src_tex);
            let dst = texture_info(&destination, &dst_tex);
            with_encoder(encoder, "copyTextureToTexture", |e| {
                e.copy_texture_to_texture(src, dst, size)
            })?;
            Ok(())
        })
    }

    pub fn clear_buffer(
        encoder: u32,
        buffer_id: u32,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<(), String> {
        guard(|| {
            let offset = enforce_u64("offset", offset.unwrap_or(0.0))?;
            let size = size.map(|s| enforce_u64("size", s)).transpose()?;
            let buf = buffer(buffer_id)?;
            let end = offset.checked_add(size.unwrap_or(buf.size().saturating_sub(offset)));
            if !offset.is_multiple_of(4)
                || !size.unwrap_or(0).is_multiple_of(4)
                || end.is_none_or(|end| end > buf.size())
            {
                return invalidate_open(
                    encoder,
                    "clearBuffer",
                    format!(
                        "clearBuffer: offset {offset} and size {size:?} must be multiples of 4 inside {} bytes",
                        buf.size()
                    ),
                );
            }
            with_encoder(encoder, "clearBuffer", |e| {
                e.clear_buffer(&buf, offset, size)
            })?;
            Ok(())
        })
    }

    pub fn resolve_query_set(
        encoder: u32,
        query_set: u32,
        first_query: u32,
        query_count: u32,
        destination: u32,
        destination_offset: f64,
    ) -> Result<(), String> {
        guard(|| {
            let destination_offset = enforce_u64("destinationOffset", destination_offset)?;
            let set_entry = registry::get::<QuerySetEntry>(query_set)?;
            let dst = buffer(destination)?;
            if let Some(problem) = query_set_problem(
                &set_entry,
                if matches!(set_entry.ty, wgpu::QueryType::Occlusion) {
                    "occlusion"
                } else {
                    "timestamp"
                },
                "resolveQuerySet",
            ) {
                return invalidate_open(encoder, "resolveQuerySet", problem);
            }
            let set = set_entry.query_set;
            let Some(end) = first_query.checked_add(query_count) else {
                return invalidate_open(
                    encoder,
                    "resolveQuerySet",
                    "resolveQuerySet: firstQuery + queryCount overflows".into(),
                );
            };
            if !destination_offset.is_multiple_of(256) {
                return invalidate_open(
                    encoder,
                    "resolveQuerySet",
                    format!(
                        "resolveQuerySet: destinationOffset {destination_offset} is not a multiple of 256"
                    ),
                );
            }
            with_encoder(encoder, "resolveQuerySet", |e| {
                e.resolve_query_set(&set, first_query..end, &dst, destination_offset)
            })?;
            Ok(())
        })
    }

    pub fn push_debug_group(encoder: u32, group_label: String) -> Result<(), String> {
        guard(|| {
            with_encoder(encoder, "pushDebugGroup", |e| {
                e.push_debug_group(&group_label)
            })?;
            Ok(())
        })
    }

    pub fn pop_debug_group(encoder: u32) -> Result<(), String> {
        guard(|| {
            with_encoder(encoder, "popDebugGroup", |e| e.pop_debug_group())?;
            Ok(())
        })
    }

    pub fn insert_debug_marker(encoder: u32, marker_label: String) -> Result<(), String> {
        guard(|| {
            with_encoder(encoder, "insertDebugMarker", |e| {
                e.insert_debug_marker(&marker_label)
            })?;
            Ok(())
        })
    }

    pub fn finish(encoder: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let _: Label = read("GPUCommandBufferDescriptor", &descriptor)?;
            finish(encoder)
        })
    }

    pub fn finish_plain(encoder: u32) -> Result<u32, String> {
        guard(|| finish(encoder))
    }
}

fn open(entry: &DeviceEntry, name: &str) -> u32 {
    let encoder = entry
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: label(name) });
    registry::insert(CommandEncoderEntry {
        encoder: Some(encoder),
        device: entry.id,
        state: EncoderState::Open,
        invalid: None,
    })
}

fn finish(encoder: u32) -> Result<u32, NativeError> {
    let (device, state, invalid, finished) =
        registry::with_mut::<CommandEncoderEntry, _>(encoder, |e| {
            let state = e.state;
            e.state = EncoderState::Ended;
            (e.device, state, e.invalid.take(), e.encoder.take())
        })?;
    let problem = match state {
        EncoderState::Ended => Some("the command encoder is already finished".to_owned()),
        EncoderState::Locked => Some("a pass is still open".to_owned()),
        EncoderState::Open => invalid,
    };
    let buffer = match (problem, finished) {
        (None, Some(e)) => Some(e.finish()),
        (problem, _) => {
            DeviceEntry::get(device)?.report(
                GpuErrorKind::Validation,
                format!(
                    "finish: {}",
                    problem.unwrap_or_else(|| "the command encoder is invalid".into())
                ),
            );
            None
        }
    };
    Ok(registry::insert(CommandBufferEntry { buffer, device }))
}

fn invalidate_open(id: Id, what: &str, reason: String) -> Result<(), NativeError> {
    admit(id, what, |e| {
        e.invalid.get_or_insert(reason);
    })?;
    Ok(())
}

fn buffer_copy_problem(
    src: &wgpu::Buffer,
    src_offset: u64,
    dst: &wgpu::Buffer,
    dst_offset: u64,
    size: Option<u64>,
) -> Option<String> {
    let size = size.unwrap_or_else(|| src.size().saturating_sub(src_offset));
    if !src_offset.is_multiple_of(4) || !dst_offset.is_multiple_of(4) || !size.is_multiple_of(4) {
        return Some(format!(
            "copyBufferToBuffer: sourceOffset {src_offset}, destinationOffset {dst_offset} and size {size} must be multiples of 4"
        ));
    }
    if src_offset
        .checked_add(size)
        .is_none_or(|end| end > src.size())
        || dst_offset
            .checked_add(size)
            .is_none_or(|end| end > dst.size())
    {
        return Some(format!(
            "copyBufferToBuffer: {size} bytes from {src_offset} to {dst_offset} do not fit the buffers ({} and {} bytes)",
            src.size(),
            dst.size()
        ));
    }
    None
}

fn row_alignment_problem(layout: &wgpu::TexelCopyBufferLayout) -> Option<String> {
    layout
        .bytes_per_row
        .filter(|b| !b.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT))
        .map(|b| {
            format!(
                "bytesPerRow {b} is not a multiple of {}",
                wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
            )
        })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn an_encoder_command_takes_one_write_lock() {
        let encoder = registry::insert(CommandEncoderEntry {
            encoder: None,
            device: 0,
            state: EncoderState::Open,
            invalid: None,
        });
        let writes = || registry::locks_taken().1;
        let before = writes();
        assert_eq!(with_encoder(encoder, "test", |_| ()).unwrap(), None);
        assert_eq!(writes() - before, 1);
        let before = writes();
        invalidate_open(encoder, "test", "broken".into()).unwrap();
        assert_eq!(writes() - before, 1);
        let before = writes();
        assert_eq!(lock(encoder, "test").unwrap(), (0, true));
        assert_eq!(writes() - before, 1);
        assert_eq!(with_encoder(encoder, "test", |_| ()).unwrap(), None);
        let invalid = registry::with_mut::<CommandEncoderEntry, _>(encoder, |e| e.invalid.clone());
        assert_eq!(invalid.unwrap().as_deref(), Some("broken"));
        registry::release(encoder);
    }

    #[test]
    fn render_pass_colors_stay_inline_up_to_four_attachments() {
        let attachments = [
            JsonValue::Null,
            JsonValue::Null,
            JsonValue::Null,
            JsonValue::Null,
        ];
        let before = crate::alloc_count::allocations();
        let (mut pass, error) = RenderPassDescriptor {
            label: "",
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            max_draw_count: None,
        }
        .resolve()
        .unwrap();
        let allocated = crate::alloc_count::allocations() - before;
        assert_eq!(error, None);
        assert_eq!(pass.colors.len(), 4);
        assert!(!pass.colors.spilled());
        assert_eq!(allocated, 0);
        pass.colors.push(None);
        assert!(pass.colors.spilled());
    }

    #[test]
    fn a_texture_stands_for_its_default_view_in_every_attachment() {
        use crate::api::device::WgpuDevice;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let make = |format, sample_count| {
            registry::insert(TextureEntry {
                texture: device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 4,
                        height: 4,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                }),
                device: device_id,
                frame_of: None,
                tracked: None,
            })
        };
        let color = make(wgpu::TextureFormat::Rgba8Unorm, 4);
        let resolve = make(wgpu::TextureFormat::Rgba8Unorm, 1);
        let depth = make(wgpu::TextureFormat::Depth24Plus, 4);
        let encoder = WgpuCommandEncoder::create(device_id, serde_json::json!({})).unwrap();
        WgpuDevice::push_error_scope(device_id, "validation".into()).unwrap();
        let pass = WgpuCommandEncoder::begin_render_pass(
            encoder,
            serde_json::json!({
                "colorAttachments": [
                    { "view": color, "resolveTarget": resolve, "loadOp": "clear", "storeOp": "discard" },
                ],
                "depthStencilAttachment": {
                    "view": depth,
                    "depthClearValue": 1.0,
                    "depthLoadOp": "clear",
                    "depthStoreOp": "store",
                },
            }),
        )
        .expect("textures are accepted as views");
        crate::api::render_pass_encoder::WgpuRenderPassEncoder::end(pass).unwrap();
        WgpuCommandEncoder::finish(encoder, serde_json::json!({})).unwrap();
        assert_eq!(
            WgpuDevice::pop_error_scope(device_id).unwrap(),
            JsonValue::Null
        );
        registry::release_many(&[pass, encoder, color, resolve, depth, device_id]);
    }

    #[test]
    fn multi_attachment_begin_render_pass_takes_one_texture_view_read_lock() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let make_view = |format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            registry::insert(TextureViewEntry {
                view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
                device: device_id,
                frame_of: None,
            })
        };
        let color_a = make_view(wgpu::TextureFormat::Rgba8Unorm);
        let resolve_a = make_view(wgpu::TextureFormat::Rgba8Unorm);
        let color_b = make_view(wgpu::TextureFormat::Rgba8Unorm);
        let depth = make_view(wgpu::TextureFormat::Depth24Plus);
        let encoder = registry::insert(CommandEncoderEntry {
            encoder: None,
            device: device_id,
            state: EncoderState::Open,
            invalid: None,
        });
        let descriptor = serde_json::json!({
            "colorAttachments": [
                {
                    "view": color_a,
                    "resolveTarget": resolve_a,
                    "loadOp": "clear",
                    "storeOp": "store",
                },
                {
                    "view": color_b,
                    "loadOp": "load",
                    "storeOp": "store",
                },
            ],
            "depthStencilAttachment": {
                "view": depth,
                "depthClearValue": 1.0,
                "depthLoadOp": "clear",
                "depthStoreOp": "store",
            },
        });
        let before = registry::locks_taken();
        let pass =
            WgpuCommandEncoder::begin_render_pass(encoder, descriptor).expect("render pass began");
        let after = registry::locks_taken();
        assert_eq!(after.0 - before.0, 1);
        assert_eq!(after.1 - before.1, 2);
        registry::release_many(&[pass, encoder, color_a, resolve_a, color_b, depth, device_id]);
    }
}
