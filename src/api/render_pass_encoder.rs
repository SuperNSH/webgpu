use std::ops::Range;

use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        bind_group::BindGroupEntry,
        buffer::BufferEntry,
        command_encoder::{self, OwnedRenderPass},
        device::DeviceEntry,
        render_bundle::RenderBundleEntry,
        render_pipeline::RenderPipelineEntry,
    },
    bytes::{Batch, Bytes, DynamicOffsets, op, unknown_op},
    convert::read,
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Offsets {
    start: u32,
    len: u32,
}

impl Offsets {
    fn push(arena: &mut Vec<u32>, offsets: &[u32]) -> Self {
        let start = arena.len() as u32;
        arena.extend_from_slice(offsets);
        Self {
            start,
            len: offsets.len() as u32,
        }
    }

    pub(crate) fn of(self, arena: &[u32]) -> &[u32] {
        &arena[self.start as usize..(self.start + self.len) as usize]
    }
}

pub(crate) trait Command {
    fn bind_offsets(&mut self) -> Option<&mut Offsets>;
}

pub(crate) enum DrawCommand {
    SetPipeline(wgpu::RenderPipeline),
    SetBindGroup(u32, Option<wgpu::BindGroup>, Offsets),
    SetVertexBuffer(u32, Option<(wgpu::Buffer, Range<u64>)>),
    SetIndexBuffer(wgpu::Buffer, wgpu::IndexFormat, Range<u64>),
    Draw(Range<u32>, Range<u32>),
    DrawIndexed(Range<u32>, i32, Range<u32>),
    DrawIndirect(wgpu::Buffer, u64),
    DrawIndexedIndirect(wgpu::Buffer, u64),
    SetImmediates(u32, Box<[u8]>),
}

impl Command for DrawCommand {
    fn bind_offsets(&mut self) -> Option<&mut Offsets> {
        match self {
            DrawCommand::SetBindGroup(_, _, offsets) => Some(offsets),
            _ => None,
        }
    }
}

pub(crate) enum RenderCommand {
    Draw(DrawCommand),
    SetViewport([f32; 6]),
    SetScissorRect([u32; 4]),
    SetBlendConstant(Box<wgpu::Color>),
    SetStencilReference(u32),
    BeginOcclusionQuery(u32),
    EndOcclusionQuery,
    ExecuteBundles(Box<[wgpu::RenderBundle]>),
    PushDebugGroup(Box<str>),
    PopDebugGroup,
    InsertDebugMarker(Box<str>),
}

impl Command for RenderCommand {
    fn bind_offsets(&mut self) -> Option<&mut Offsets> {
        match self {
            RenderCommand::Draw(draw) => draw.bind_offsets(),
            _ => None,
        }
    }
}

pub(crate) trait DrawTarget<'a> {
    fn replay(&mut self, command: &'a DrawCommand, offsets: &'a [u32]);
}

macro_rules! draw_target {
    ($ty:ty) => {
        impl<'a> DrawTarget<'a> for $ty {
            fn replay(&mut self, command: &'a DrawCommand, offsets: &'a [u32]) {
                match command {
                    DrawCommand::SetPipeline(p) => self.set_pipeline(p),
                    DrawCommand::SetBindGroup(i, g, o) => {
                        self.set_bind_group(*i, g.as_ref(), o.of(offsets))
                    }
                    DrawCommand::SetVertexBuffer(slot, bound) => self.set_vertex_buffer(
                        *slot,
                        bound.as_ref().map(|(b, range)| b.slice(range.clone())),
                    ),
                    DrawCommand::SetIndexBuffer(b, format, range) => {
                        self.set_index_buffer(b.slice(range.clone()), *format)
                    }
                    DrawCommand::Draw(v, i) => self.draw(v.clone(), i.clone()),
                    DrawCommand::DrawIndexed(idx, base, i) => {
                        self.draw_indexed(idx.clone(), *base, i.clone())
                    }
                    DrawCommand::DrawIndirect(b, o) => self.draw_indirect(b, *o),
                    DrawCommand::DrawIndexedIndirect(b, o) => self.draw_indexed_indirect(b, *o),
                    DrawCommand::SetImmediates(o, data) => self.set_immediates(*o, data),
                }
            }
        }
    };
}

draw_target!(wgpu::RenderPass<'_>);
draw_target!(wgpu::RenderBundleEncoder<'a>);

fn replay(pass: &mut wgpu::RenderPass<'_>, commands: &[RenderCommand], offsets: &[u32]) {
    for command in commands {
        match command {
            RenderCommand::Draw(c) => pass.replay(c, offsets),
            RenderCommand::SetViewport([x, y, w, h, min, max]) => {
                pass.set_viewport(*x, *y, *w, *h, *min, *max)
            }
            RenderCommand::SetScissorRect([x, y, w, h]) => pass.set_scissor_rect(*x, *y, *w, *h),
            RenderCommand::SetBlendConstant(c) => pass.set_blend_constant(**c),
            RenderCommand::SetStencilReference(r) => pass.set_stencil_reference(*r),
            RenderCommand::BeginOcclusionQuery(i) => pass.begin_occlusion_query(*i),
            RenderCommand::EndOcclusionQuery => pass.end_occlusion_query(),
            RenderCommand::ExecuteBundles(b) => pass.execute_bundles(b.iter()),
            RenderCommand::PushDebugGroup(l) => pass.push_debug_group(l),
            RenderCommand::PopDebugGroup => pass.pop_debug_group(),
            RenderCommand::InsertDebugMarker(l) => pass.insert_debug_marker(l),
        }
    }
}

pub struct RenderPassEntry {
    pub device: Id,
    pub(crate) encoder: Id,
    pub(crate) target: OwnedRenderPass,
    pub(crate) commands: Vec<RenderCommand>,
    pub(crate) offsets: Vec<u32>,
    pub(crate) error: Option<String>,
    pub ended: bool,
}

impl RenderPassEntry {
    pub(crate) fn new(
        device: Id,
        encoder: Id,
        target: OwnedRenderPass,
        error: Option<String>,
    ) -> Self {
        Self {
            device,
            encoder,
            target,
            commands: Vec::new(),
            offsets: Vec::new(),
            error,
            ended: false,
        }
    }

    fn end(&mut self) -> Result<EndedPass, Id> {
        if self.ended {
            return Err(self.device);
        }
        self.ended = true;
        Ok(EndedPass {
            encoder: self.encoder,
            error: self.error.take(),
            commands: std::mem::take(&mut self.commands),
            offsets: std::mem::take(&mut self.offsets),
            target: std::mem::replace(&mut self.target, OwnedRenderPass::empty()),
        })
    }
}

struct EndedPass {
    encoder: Id,
    error: Option<String>,
    commands: Vec<RenderCommand>,
    offsets: Vec<u32>,
    target: OwnedRenderPass,
}

impl EndedPass {
    fn replay(self) -> Result<(), NativeError> {
        let Self {
            encoder,
            error,
            commands,
            offsets,
            target,
        } = self;
        command_encoder::unlock(encoder, error, |e| {
            target.run(e, |p| replay(p, &commands, &offsets));
        })
    }
}

pub(crate) trait Recording: registry::Entry {
    type Command: Command;
    const KIND: &'static str;
    fn device(&self) -> Id;
    fn ended(&self) -> bool;
    fn commands(&mut self) -> &mut Vec<Self::Command>;
    fn offsets(&mut self) -> &mut Vec<u32>;
    fn error(&mut self) -> &mut Option<String>;

    fn push(&mut self, what: &str, made: Made<Self::Command>, offsets: &[u32]) {
        match made {
            Ok(mut command) => {
                if let Some(at) = command.bind_offsets() {
                    *at = Offsets::push(self.offsets(), offsets);
                }
                self.commands().push(command);
            }
            Err(e) => {
                self.error().get_or_insert_with(|| format!("{what}: {e}"));
            }
        }
    }
}

impl Recording for RenderPassEntry {
    type Command = RenderCommand;
    const KIND: &'static str = "render pass";
    fn device(&self) -> Id {
        self.device
    }
    fn ended(&self) -> bool {
        self.ended
    }
    fn commands(&mut self) -> &mut Vec<RenderCommand> {
        &mut self.commands
    }
    fn offsets(&mut self) -> &mut Vec<u32> {
        &mut self.offsets
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
}

pub(crate) type Made<C> = Result<C, String>;

pub(crate) fn record<T: Recording>(
    id: Id,
    what: &str,
    offsets: &[u32],
    make: impl FnOnce() -> Result<Made<T::Command>, NativeError>,
) -> Result<(), NativeError> {
    let made = make()?;
    let (device, ended) = registry::with_mut::<T, _>(id, |r| {
        if !r.ended() {
            r.push(what, made, offsets);
        }
        (r.device(), r.ended())
    })?;
    if ended {
        report_ended::<T>(device, &[what])?;
    }
    Ok(())
}

pub(crate) fn report_ended<T: Recording>(device: Id, whats: &[&str]) -> Result<(), NativeError> {
    if whats.is_empty() {
        return Ok(());
    }
    let entry = DeviceEntry::get(device)?;
    for what in whats {
        entry.report(
            GpuErrorKind::Validation,
            format!("{what}: the {} has ended", T::KIND),
        );
    }
    Ok(())
}

pub(crate) type Late = SmallVec<[&'static str; 4]>;

type DecodedCommand<C> = (&'static str, Made<C>, Range<usize>);

pub(crate) struct DecodedBatch<C> {
    commands: SmallVec<[DecodedCommand<C>; 32]>,
    offsets: SmallVec<[u32; 32]>,
}

pub(crate) fn decode_batch<C>(
    commands: &[u8],
    device: Id,
    mut decode: impl FnMut(
        &mut Batch<'_>,
        &mut SmallVec<[u32; 8]>,
        Id,
    ) -> Result<(&'static str, Made<C>), NativeError>,
) -> (DecodedBatch<C>, Option<NativeError>) {
    let mut batch = Batch::new(commands);
    let mut decoded = DecodedBatch {
        commands: SmallVec::new(),
        offsets: SmallVec::new(),
    };
    let mut offsets = SmallVec::new();
    while !batch.is_empty() {
        offsets.clear();
        match decode(&mut batch, &mut offsets, device) {
            Ok((what, made)) => {
                let start = decoded.offsets.len();
                decoded.offsets.extend_from_slice(&offsets);
                let range = start..decoded.offsets.len();
                decoded.commands.push((what, made, range));
            }
            Err(e) => return (decoded, Some(e)),
        }
    }
    (decoded, None)
}

pub(crate) fn record_batch<T: Recording>(
    r: &mut T,
    decoded: DecodedBatch<T::Command>,
    late: &mut Late,
) {
    for (what, made, range) in decoded.commands {
        if r.ended() {
            late.push(what);
        } else {
            r.push(what, made, &decoded.offsets[range]);
        }
    }
}

pub(crate) fn buffer_range(
    buffer: &wgpu::Buffer,
    offset: u64,
    size: Option<u64>,
) -> Made<Option<Range<u64>>> {
    let whole = buffer.size();
    let size = match size {
        Some(s) => s,
        None if offset <= whole => whole - offset,
        None => {
            return Err(format!(
                "offset {offset} is past the buffer's {whole} bytes"
            ));
        }
    };
    match offset.checked_add(size) {
        Some(end) if end <= whole => Ok((size > 0).then_some(offset..end)),
        _ => Err(format!(
            "[{offset}, {offset} + {size}) is outside the buffer's {whole} bytes"
        )),
    }
}

pub(crate) fn bind_group(
    bind_group: Option<u32>,
) -> Result<Made<Option<wgpu::BindGroup>>, NativeError> {
    let Some(id) = bind_group else {
        return Ok(Ok(None));
    };
    registry::with(id, |g: &BindGroupEntry| {
        if g.valid {
            Ok(Some(g.bind_group.clone()))
        } else {
            Err("the bind group is invalid".into())
        }
    })
}

pub(crate) fn set_bind_group(
    index: u32,
    group: Option<u32>,
) -> Result<Made<DrawCommand>, NativeError> {
    Ok(bind_group(group)?.map(|g| DrawCommand::SetBindGroup(index, g, Offsets::default())))
}

pub(crate) fn set_pipeline(pipeline: u32) -> Result<Made<DrawCommand>, NativeError> {
    registry::with(pipeline, |p: &RenderPipelineEntry| {
        Ok(DrawCommand::SetPipeline(p.pipeline.clone()))
    })
}

pub(crate) fn set_vertex_buffer(
    device: impl FnOnce() -> Result<Id, NativeError>,
    slot: u32,
    buffer: Option<u32>,
    offset: f64,
    size: Option<f64>,
) -> Result<Made<DrawCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("offset", offset)?;
    let size = size
        .map(|s| command_encoder::enforce_u64("size", s))
        .transpose()?;
    let Some(id) = buffer else {
        return Ok(Ok(DrawCommand::SetVertexBuffer(slot, None)));
    };
    let buffer = registry::with(id, |b: &BufferEntry| b.buffer.clone())?;
    if !offset.is_multiple_of(4) {
        return Ok(Err(format!("offset {offset} is not a multiple of 4")));
    }
    match buffer_range(&buffer, offset, size) {
        Ok(Some(range)) => Ok(Ok(DrawCommand::SetVertexBuffer(
            slot,
            Some((buffer, range)),
        ))),
        Ok(None) => {
            let empty = DeviceEntry::get(device()?)?.empty_vertex_buffer();
            Ok(Ok(DrawCommand::SetVertexBuffer(slot, Some((empty, 0..4)))))
        }
        Err(e) => Ok(Err(e)),
    }
}

pub(crate) fn parse_index_format(format: &str) -> Result<wgpu::IndexFormat, NativeError> {
    match format {
        "uint16" => Ok(wgpu::IndexFormat::Uint16),
        "uint32" => Ok(wgpu::IndexFormat::Uint32),
        other => Err(NativeError::type_error(format!(
            "GPUIndexFormat: {}",
            crate::convert::unknown_variant(other, &["uint16", "uint32"])
        ))),
    }
}

fn index_format_code(code: u32) -> Result<wgpu::IndexFormat, NativeError> {
    match code {
        0 => Ok(wgpu::IndexFormat::Uint16),
        1 => Ok(wgpu::IndexFormat::Uint32),
        other => Err(NativeError::type_error(format!(
            "{other} is not a GPUIndexFormat code"
        ))),
    }
}

pub(crate) fn set_index_buffer(
    buffer: u32,
    format: wgpu::IndexFormat,
    offset: f64,
    size: Option<f64>,
) -> Result<Made<DrawCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("offset", offset)?;
    let size = size
        .map(|s| command_encoder::enforce_u64("size", s))
        .transpose()?;
    let buffer = registry::with(buffer, |b: &BufferEntry| b.buffer.clone())?;
    let element = match format {
        wgpu::IndexFormat::Uint16 => 2,
        wgpu::IndexFormat::Uint32 => 4,
    };
    if !offset.is_multiple_of(element) {
        return Ok(Err(format!(
            "offset {offset} is not a multiple of the index size {element}"
        )));
    }
    Ok(
        buffer_range(&buffer, offset, size).and_then(|range| match range {
            Some(range) => Ok(DrawCommand::SetIndexBuffer(buffer, format, range)),
            None => Err("an empty index buffer range cannot be bound in wgpu".into()),
        }),
    )
}

pub(crate) fn draw_indirect(
    indexed: bool,
    buffer: u32,
    offset: f64,
) -> Result<Made<DrawCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("indirectOffset", offset)?;
    let buffer = registry::with(buffer, |b: &BufferEntry| b.buffer.clone())?;
    let args = if indexed { 20 } else { 16 };
    if !offset.is_multiple_of(4) || offset.checked_add(args).is_none_or(|e| e > buffer.size()) {
        return Ok(Err(format!(
            "indirectOffset {offset} must be a multiple of 4 with {args} bytes of arguments inside the buffer's {} bytes",
            buffer.size()
        )));
    }
    Ok(Ok(if indexed {
        DrawCommand::DrawIndexedIndirect(buffer, offset)
    } else {
        DrawCommand::DrawIndirect(buffer, offset)
    }))
}

pub(crate) fn span(first: Option<u32>, count: u32) -> Range<u32> {
    let first = first.unwrap_or(0);
    first..first.saturating_add(count)
}

pub(crate) fn immediates(offset: u32, data: Bytes) -> Made<(u32, Box<[u8]>)> {
    if !offset.is_multiple_of(4) || !data.0.len().is_multiple_of(4) {
        return Err(format!(
            "rangeOffset {offset} and the {} bytes of data must be multiples of 4",
            data.0.len()
        ));
    }
    Ok((offset, data.0.into_boxed_slice()))
}

fn draw_span(
    count: u32,
    instances: Option<u32>,
    first: Option<u32>,
    first_instance: Option<u32>,
) -> DrawCommand {
    DrawCommand::Draw(
        span(first, count),
        span(first_instance, instances.unwrap_or(1)),
    )
}

fn draw_indexed_span(
    count: u32,
    instances: Option<u32>,
    first: Option<u32>,
    base_vertex: Option<i32>,
    first_instance: Option<u32>,
) -> DrawCommand {
    DrawCommand::DrawIndexed(
        span(first, count),
        base_vertex.unwrap_or(0),
        span(first_instance, instances.unwrap_or(1)),
    )
}

fn viewport(viewport: [f32; 6]) -> Made<RenderCommand> {
    let [_, _, width, height, min_depth, max_depth] = viewport;
    if !(0.0..=1.0).contains(&min_depth)
        || !(0.0..=1.0).contains(&max_depth)
        || min_depth > max_depth
        || width < 0.0
        || height < 0.0
    {
        return Err(format!(
            "width {width} and height {height} must be >= 0, and 0 <= minDepth {min_depth} <= maxDepth {max_depth} <= 1"
        ));
    }
    Ok(RenderCommand::SetViewport(viewport))
}

type Decoded = (&'static str, Made<RenderCommand>);

fn decode(
    batch: &mut Batch<'_>,
    offsets: &mut SmallVec<[u32; 8]>,
    device: Id,
) -> Result<Decoded, NativeError> {
    let draw = |what, made: Made<DrawCommand>| (what, made.map(RenderCommand::Draw));
    Ok(match batch.u32()? {
        op::SET_PIPELINE => draw("setPipeline", set_pipeline(batch.u32()?)?),
        op::SET_BIND_GROUP => {
            let index = batch.u32()?;
            let group = batch.opt_u32()?;
            batch.offsets(offsets)?;
            draw("setBindGroup", set_bind_group(index, group)?)
        }
        op::SET_VERTEX_BUFFER => {
            let (slot, buffer) = (batch.u32()?, batch.opt_u32()?);
            let (offset, size) = (batch.f64()?, batch.opt_f64()?);
            let made = set_vertex_buffer(|| Ok(device), slot, buffer, offset, size)?;
            draw("setVertexBuffer", made)
        }
        op::SET_INDEX_BUFFER => {
            let (buffer, format) = (batch.u32()?, index_format_code(batch.u32()?)?);
            let (offset, size) = (batch.f64()?, batch.opt_f64()?);
            draw(
                "setIndexBuffer",
                set_index_buffer(buffer, format, offset, size)?,
            )
        }
        op::DRAW => {
            let count = batch.u32()?;
            let (instances, first) = (batch.opt_u32()?, batch.opt_u32()?);
            let first_instance = batch.opt_u32()?;
            draw(
                "draw",
                Ok(draw_span(count, instances, first, first_instance)),
            )
        }
        op::DRAW_INDEXED => {
            let count = batch.u32()?;
            let (instances, first) = (batch.opt_u32()?, batch.opt_u32()?);
            let (base_vertex, first_instance) = (batch.opt_i32()?, batch.opt_u32()?);
            let made = draw_indexed_span(count, instances, first, base_vertex, first_instance);
            draw("drawIndexed", Ok(made))
        }
        op::DRAW_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.f64()?);
            draw("drawIndirect", draw_indirect(false, buffer, offset)?)
        }
        op::DRAW_INDEXED_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.f64()?);
            draw("drawIndexedIndirect", draw_indirect(true, buffer, offset)?)
        }
        op::SET_VIEWPORT => {
            let mut values = [0.0; 6];
            for value in &mut values {
                *value = batch.f64()? as f32;
            }
            ("setViewport", viewport(values))
        }
        op::SET_SCISSOR_RECT => {
            let rect = [batch.u32()?, batch.u32()?, batch.u32()?, batch.u32()?];
            ("setScissorRect", Ok(RenderCommand::SetScissorRect(rect)))
        }
        op::SET_STENCIL_REFERENCE => {
            let reference = batch.u32()?;
            (
                "setStencilReference",
                Ok(RenderCommand::SetStencilReference(reference)),
            )
        }
        other => return Err(unknown_op(other)),
    })
}

fn encode(pass: Id, commands: &[u8], end: bool) -> Result<(), NativeError> {
    let device = registry::with(pass, |p: &RenderPassEntry| p.device)?;
    let (decoded, failed) = decode_batch(commands, device, decode);
    let mut late = Late::new();
    let ended = registry::with_mut::<RenderPassEntry, _>(pass, |p| {
        record_batch(p, decoded, &mut late);
        (end && failed.is_none()).then(|| p.end())
    })?;
    report_ended::<RenderPassEntry>(device, &late)?;
    if let Some(e) = failed {
        return Err(e);
    }
    match ended {
        None => Ok(()),
        Some(Ok(ended)) => ended.replay(),
        Some(Err(device)) => {
            DeviceEntry::get(device)?.report(
                GpuErrorKind::Validation,
                "end: the render pass has already ended",
            );
            Ok(())
        }
    }
}

fn rec(
    pass: u32,
    what: &str,
    make: impl FnOnce() -> Result<Made<RenderCommand>, NativeError>,
) -> Result<(), String> {
    guard(|| record::<RenderPassEntry>(pass, what, &[], make))
}

fn draw(
    pass: u32,
    what: &str,
    make: impl FnOnce() -> Result<Made<DrawCommand>, NativeError>,
) -> Result<(), String> {
    rec(pass, what, || Ok(make()?.map(RenderCommand::Draw)))
}

#[module]
pub struct WgpuRenderPassEncoder;

#[module]
impl WgpuRenderPassEncoder {
    pub fn encode(pass: u32, commands: Bytes) -> Result<(), String> {
        guard(|| encode(pass, &commands.0, false))
    }

    pub fn encode_and_end(pass: u32, commands: Bytes) -> Result<(), String> {
        guard(|| encode(pass, &commands.0, true))
    }

    pub fn set_pipeline(pass: u32, pipeline: u32) -> Result<(), String> {
        draw(pass, "setPipeline", || set_pipeline(pipeline))
    }

    pub fn set_bind_group(
        pass: u32,
        index: u32,
        bind_group: Option<u32>,
        dynamic_offsets: DynamicOffsets,
    ) -> Result<(), String> {
        guard(|| {
            record::<RenderPassEntry>(pass, "setBindGroup", &dynamic_offsets.0, || {
                Ok(set_bind_group(index, bind_group)?.map(RenderCommand::Draw))
            })
        })
    }

    pub fn set_vertex_buffer(
        pass: u32,
        slot: u32,
        buffer: Option<u32>,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<(), String> {
        draw(pass, "setVertexBuffer", || {
            let device = || registry::with_mut::<RenderPassEntry, _>(pass, |p| p.device);
            set_vertex_buffer(device, slot, buffer, offset.unwrap_or(0.0), size)
        })
    }

    pub fn set_index_buffer(
        pass: u32,
        buffer: u32,
        index_format: String,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<(), String> {
        draw(pass, "setIndexBuffer", || {
            let format = parse_index_format(&index_format)?;
            set_index_buffer(buffer, format, offset.unwrap_or(0.0), size)
        })
    }

    pub fn draw(
        pass: u32,
        vertex_count: u32,
        instance_count: Option<u32>,
        first_vertex: Option<u32>,
        first_instance: Option<u32>,
    ) -> Result<(), String> {
        draw(pass, "draw", || {
            Ok(Ok(draw_span(
                vertex_count,
                instance_count,
                first_vertex,
                first_instance,
            )))
        })
    }

    pub fn draw_indexed(
        pass: u32,
        index_count: u32,
        instance_count: Option<u32>,
        first_index: Option<u32>,
        base_vertex: Option<i32>,
        first_instance: Option<u32>,
    ) -> Result<(), String> {
        draw(pass, "drawIndexed", || {
            Ok(Ok(draw_indexed_span(
                index_count,
                instance_count,
                first_index,
                base_vertex,
                first_instance,
            )))
        })
    }

    pub fn draw_indirect(
        pass: u32,
        indirect_buffer: u32,
        indirect_offset: f64,
    ) -> Result<(), String> {
        draw(pass, "drawIndirect", || {
            draw_indirect(false, indirect_buffer, indirect_offset)
        })
    }

    pub fn draw_indexed_indirect(
        pass: u32,
        indirect_buffer: u32,
        indirect_offset: f64,
    ) -> Result<(), String> {
        draw(pass, "drawIndexedIndirect", || {
            draw_indirect(true, indirect_buffer, indirect_offset)
        })
    }

    pub fn set_immediates(pass: u32, range_offset: u32, data: Bytes) -> Result<(), String> {
        draw(pass, "setImmediates", || {
            Ok(immediates(range_offset, data).map(|(o, d)| DrawCommand::SetImmediates(o, d)))
        })
    }

    pub fn set_viewport(
        pass: u32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        min_depth: f32,
        max_depth: f32,
    ) -> Result<(), String> {
        rec(pass, "setViewport", || {
            Ok(viewport([x, y, width, height, min_depth, max_depth]))
        })
    }

    pub fn set_scissor_rect(
        pass: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        rec(pass, "setScissorRect", || {
            Ok(Ok(RenderCommand::SetScissorRect([x, y, width, height])))
        })
    }

    pub fn set_blend_constant(pass: u32, color: JsonValue) -> Result<(), String> {
        rec(pass, "setBlendConstant", || {
            let color: wgpu::Color = read("GPUColor", &color)?;
            Ok(Ok(RenderCommand::SetBlendConstant(Box::new(color))))
        })
    }

    pub fn set_blend_constant_rgba(
        pass: u32,
        r: f64,
        g: f64,
        b: f64,
        a: f64,
    ) -> Result<(), String> {
        rec(pass, "setBlendConstant", || {
            let color = wgpu::Color { r, g, b, a };
            Ok(Ok(RenderCommand::SetBlendConstant(Box::new(color))))
        })
    }

    pub fn set_stencil_reference(pass: u32, reference: u32) -> Result<(), String> {
        rec(pass, "setStencilReference", || {
            Ok(Ok(RenderCommand::SetStencilReference(reference)))
        })
    }

    pub fn begin_occlusion_query(pass: u32, query_index: u32) -> Result<(), String> {
        let set = guard(|| {
            registry::with_mut::<RenderPassEntry, _>(pass, |p| p.target.occlusion.clone())
        })?;
        rec(pass, "beginOcclusionQuery", || {
            Ok(match set {
                None => Err("the pass has no occlusionQuerySet".into()),
                Some(set) => match command_encoder::query_set_problem(
                    &set,
                    "occlusion",
                    "beginOcclusionQuery",
                ) {
                    Some(problem) => Err(problem),
                    None if query_index >= set.count => Err(format!(
                        "queryIndex {query_index} is not below the set's {} queries",
                        set.count
                    )),
                    None => Ok(RenderCommand::BeginOcclusionQuery(query_index)),
                },
            })
        })
    }

    pub fn end_occlusion_query(pass: u32) -> Result<(), String> {
        rec(pass, "endOcclusionQuery", || {
            Ok(Ok(RenderCommand::EndOcclusionQuery))
        })
    }

    pub fn execute_bundles(pass: u32, bundles: Vec<u32>) -> Result<(), String> {
        rec(pass, "executeBundles", || {
            let mut out = Vec::with_capacity(bundles.len());
            for id in bundles {
                match registry::get::<RenderBundleEntry>(id)?.bundle {
                    Some(b) => out.push(b),
                    None => return Ok(Err(format!("render bundle {id} is invalid"))),
                }
            }
            Ok(Ok(RenderCommand::ExecuteBundles(out.into_boxed_slice())))
        })
    }

    pub fn push_debug_group(pass: u32, group_label: String) -> Result<(), String> {
        rec(pass, "pushDebugGroup", || {
            Ok(Ok(RenderCommand::PushDebugGroup(group_label.into())))
        })
    }

    pub fn pop_debug_group(pass: u32) -> Result<(), String> {
        rec(pass, "popDebugGroup", || {
            Ok(Ok(RenderCommand::PopDebugGroup))
        })
    }

    pub fn insert_debug_marker(pass: u32, marker_label: String) -> Result<(), String> {
        rec(pass, "insertDebugMarker", || {
            Ok(Ok(RenderCommand::InsertDebugMarker(marker_label.into())))
        })
    }

    pub fn end(pass: u32) -> Result<(), String> {
        guard(|| encode(pass, &[], true))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::alloc_count::allocations;

    fn words(values: &[f64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn a_batch_naming_its_own_pass_as_a_resource_is_a_type_error() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device, queue, Some(adapter));
        let pass = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        let id = f64::from(pass);
        let unset = f64::NAN;
        let batches = [
            vec![f64::from(op::SET_PIPELINE), id],
            vec![f64::from(op::SET_BIND_GROUP), 0.0, id, 0.0],
            vec![f64::from(op::SET_VERTEX_BUFFER), 0.0, id, 0.0, unset],
            vec![f64::from(op::SET_INDEX_BUFFER), id, 0.0, 0.0, unset],
            vec![f64::from(op::DRAW_INDIRECT), id, 0.0],
        ];
        for ops in batches {
            let bytes = words(&ops);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(encode(pass, &bytes, false).map_err(|e| e.name));
            });
            let result = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("encode deadlocked");
            assert_eq!(result, Err(crate::error::ErrorName::TypeError), "{ops:?}");
        }
        for id in [pass, device_id] {
            registry::release(id);
        }
    }

    #[test]
    fn a_command_batch_records_under_one_lock_without_allocating() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let group = registry::insert(BindGroupEntry {
            bind_group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[],
            }),
            device: device_id,
            valid: true,
        });
        let pass = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        registry::with_mut::<RenderPassEntry, _>(pass, |p| {
            p.commands.reserve(64);
            p.offsets.reserve(64);
        })
        .unwrap();
        let unset = f64::NAN;
        let mut ops = Vec::new();
        for i in 0..8 {
            let bind = [op::SET_BIND_GROUP, 0, group, 2].map(f64::from);
            ops.extend(bind.into_iter().chain([256.0 * f64::from(i), 512.0]));
            ops.extend([f64::from(op::DRAW), 3.0, unset, unset, unset]);
            ops.extend([op::SET_SCISSOR_RECT, 0, 0, 4, 4].map(f64::from));
        }
        let bytes = words(&ops);
        let (locks, allocated) = (registry::locks_taken().1, allocations());
        encode(pass, &bytes, false).unwrap();
        assert_eq!(registry::locks_taken().1 - locks, 1);
        assert_eq!(allocations() - allocated, 0);
        let (count, offsets) = registry::with_mut::<RenderPassEntry, _>(pass, |p| {
            (p.commands.len(), p.offsets.clone())
        })
        .unwrap();
        assert_eq!(count, 24);
        assert_eq!(offsets[..4], [0, 512, 256, 512]);
        for id in [pass, group, device_id] {
            registry::release(id);
        }
    }
}
