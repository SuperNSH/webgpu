use std::ops::Range;

use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        bind_group::BindGroupEntry,
        buffer::BufferEntry,
        command_encoder::{self, OwnedRenderPass},
        device::DeviceEntry,
        query_set::QuerySetEntry,
        render_bundle::RenderBundleEntry,
        render_pipeline::RenderPipelineEntry,
    },
    bytes::{Batch, Bytes, DynamicOffsets, flag, op, unknown_op},
    convert::read,
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id, ReadGuard},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Offsets {
    start: u32,
    len: u32,
}

impl Offsets {
    fn from_range(range: Range<usize>) -> Self {
        Self {
            start: range.start as u32,
            len: range.len() as u32,
        }
    }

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

impl DrawCommand {
    pub(crate) fn is_draw(&self) -> bool {
        matches!(
            self,
            DrawCommand::Draw(..)
                | DrawCommand::DrawIndexed(..)
                | DrawCommand::DrawIndirect(..)
                | DrawCommand::DrawIndexedIndirect(..)
        )
    }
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
    ExecuteBundles(Box<[wgpu::RenderBundle]>, u64),
    PushDebugGroup(Box<str>),
    PopDebugGroup,
    InsertDebugMarker(Box<str>),
}

impl RenderCommand {
    fn draws(&self) -> u64 {
        match self {
            RenderCommand::Draw(draw) => u64::from(draw.is_draw()),
            RenderCommand::ExecuteBundles(_, draws) => *draws,
            _ => 0,
        }
    }
}

fn over_draw_count<'a>(
    commands: impl Iterator<Item = &'a RenderCommand>,
    max: u64,
) -> Option<String> {
    let draws: u64 = commands.map(RenderCommand::draws).sum();
    (draws > max).then(|| format!("end: {draws} draws are more than maxDrawCount {max}"))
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

fn replay_command(pass: &mut wgpu::RenderPass<'_>, command: &RenderCommand, offsets: &[u32]) {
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
        RenderCommand::ExecuteBundles(b, _) => pass.execute_bundles(b.iter()),
        RenderCommand::PushDebugGroup(l) => pass.push_debug_group(l),
        RenderCommand::PopDebugGroup => pass.pop_debug_group(),
        RenderCommand::InsertDebugMarker(l) => pass.insert_debug_marker(l),
    }
}

fn replay(pass: &mut wgpu::RenderPass<'_>, commands: &[RenderCommand], offsets: &[u32]) {
    for command in commands {
        replay_command(pass, command, offsets);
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

    fn end(&mut self) -> EndedPass {
        self.ended = true;
        EndedPass {
            encoder: self.encoder,
            error: self.error.take(),
            commands: EndedCommands::Recorded(
                std::mem::take(&mut self.commands),
                std::mem::take(&mut self.offsets),
            ),
            target: std::mem::replace(&mut self.target, OwnedRenderPass::empty()),
        }
    }

    fn end_direct(&mut self, decoded: DecodedBatch<RenderCommand>) -> EndedPass {
        self.ended = true;
        EndedPass {
            encoder: self.encoder,
            error: self.error.take(),
            commands: EndedCommands::Direct(Box::new(decoded)),
            target: std::mem::replace(&mut self.target, OwnedRenderPass::empty()),
        }
    }
}

pub(crate) enum EndOutcome<E> {
    Open,
    Ended(E),
    AlreadyEnded,
}

pub(crate) enum EndedCommands<C> {
    Recorded(Vec<C>, Vec<u32>),
    Direct(Box<DecodedBatch<C>>),
}

struct EndedPass {
    encoder: Id,
    error: Option<String>,
    commands: EndedCommands<RenderCommand>,
    target: OwnedRenderPass,
}

impl EndedPass {
    fn replay(self) -> Result<(), NativeError> {
        let Self {
            encoder,
            mut error,
            commands,
            target,
        } = self;
        match commands {
            EndedCommands::Recorded(commands, offsets) => {
                let error =
                    error.or_else(|| over_draw_count(commands.iter(), target.max_draw_count));
                command_encoder::unlock(encoder, error, |e| {
                    target.run(e, |p| replay(p, &commands, &offsets));
                })
            }
            EndedCommands::Direct(mut decoded) => {
                finalize_decoded(&mut error, &mut decoded.commands);
                let made = decoded
                    .commands
                    .iter()
                    .filter_map(|(_, made, _)| made.as_ref().ok());
                let error = error.or_else(|| over_draw_count(made, target.max_draw_count));
                command_encoder::unlock(encoder, error, |e| {
                    target.run(e, |p| {
                        for (_, made, _) in &decoded.commands {
                            if let Ok(command) = made {
                                replay_command(p, command, &decoded.offsets);
                            }
                        }
                    });
                })
            }
        }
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

pub(crate) type DecodedCommand<C> = (&'static str, Made<C>, Range<usize>);

pub(crate) struct DecodedBatch<C> {
    pub(crate) commands: SmallVec<[DecodedCommand<C>; 32]>,
    pub(crate) offsets: SmallVec<[u32; 32]>,
}

pub(crate) fn decode_batch<C>(
    commands: &[u8],
    mut decode: impl FnMut(
        &mut Batch<'_>,
        &mut SmallVec<[u32; 32]>,
    ) -> Result<DecodedCommand<C>, NativeError>,
) -> (DecodedBatch<C>, Option<NativeError>) {
    let mut decoded = DecodedBatch {
        commands: SmallVec::new(),
        offsets: SmallVec::new(),
    };
    let mut batch = match Batch::new(commands) {
        Ok(batch) => batch,
        Err(e) => return (decoded, Some(e)),
    };
    while !batch.is_empty() {
        match decode(&mut batch, &mut decoded.offsets) {
            Ok(entry) => decoded.commands.push(entry),
            Err(e) => return (decoded, Some(e)),
        }
    }
    (decoded, None)
}

pub(crate) fn finalize_decoded<C: Command>(
    error: &mut Option<String>,
    commands: &mut [DecodedCommand<C>],
) {
    for (what, made, range) in commands {
        match made {
            Ok(command) => {
                if let Some(at) = command.bind_offsets() {
                    *at = Offsets::from_range(range.clone());
                }
            }
            Err(e) => {
                error.get_or_insert_with(|| format!("{what}: {e}"));
            }
        }
    }
}

pub(crate) fn record_batch<T: Recording>(
    r: &mut T,
    decoded: DecodedBatch<T::Command>,
    late: &mut Late,
) {
    if r.ended() {
        for (what, _, _) in decoded.commands {
            late.push(what);
        }
        return;
    }
    r.commands().reserve(decoded.commands.len());
    r.offsets().reserve(decoded.offsets.len());
    for (what, made, range) in decoded.commands {
        r.push(what, made, &decoded.offsets[range]);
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

fn set_vertex_buffer_with(
    device: impl FnOnce() -> Result<Id, NativeError>,
    slot: u32,
    buffer: Option<wgpu::Buffer>,
    offset: u64,
    size: Option<u64>,
) -> Result<Made<DrawCommand>, NativeError> {
    let Some(buffer) = buffer else {
        return Ok(Ok(DrawCommand::SetVertexBuffer(slot, None)));
    };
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
    let buffer = buffer
        .map(|id| registry::with(id, |b: &BufferEntry| b.buffer.clone()))
        .transpose()?;
    set_vertex_buffer_with(device, slot, buffer, offset, size)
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

fn set_index_buffer_with(
    buffer: wgpu::Buffer,
    format: wgpu::IndexFormat,
    offset: u64,
    size: Option<u64>,
) -> Made<DrawCommand> {
    let element = match format {
        wgpu::IndexFormat::Uint16 => 2,
        wgpu::IndexFormat::Uint32 => 4,
    };
    if !offset.is_multiple_of(element) {
        return Err(format!(
            "offset {offset} is not a multiple of the index size {element}"
        ));
    }
    buffer_range(&buffer, offset, size).and_then(|range| match range {
        Some(range) => Ok(DrawCommand::SetIndexBuffer(buffer, format, range)),
        None => Err("an empty index buffer range cannot be bound in wgpu".into()),
    })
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
    Ok(set_index_buffer_with(buffer, format, offset, size))
}

fn draw_indirect_with(indexed: bool, buffer: wgpu::Buffer, offset: u64) -> Made<DrawCommand> {
    let args = if indexed { 20 } else { 16 };
    if !offset.is_multiple_of(4) || offset.checked_add(args).is_none_or(|e| e > buffer.size()) {
        return Err(format!(
            "indirectOffset {offset} must be a multiple of 4 with {args} bytes of arguments inside the buffer's {} bytes",
            buffer.size()
        ));
    }
    Ok(if indexed {
        DrawCommand::DrawIndexedIndirect(buffer, offset)
    } else {
        DrawCommand::DrawIndirect(buffer, offset)
    })
}

pub(crate) fn draw_indirect(
    indexed: bool,
    buffer: u32,
    offset: f64,
) -> Result<Made<DrawCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("indirectOffset", offset)?;
    let buffer = registry::with(buffer, |b: &BufferEntry| b.buffer.clone())?;
    Ok(draw_indirect_with(indexed, buffer, offset))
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

fn begin_occlusion_query(set: Option<&QuerySetEntry>, query_index: u32) -> Made<RenderCommand> {
    match set {
        None => Err("the pass has no occlusionQuerySet".into()),
        Some(set) => {
            match command_encoder::query_set_problem(set, "occlusion", "beginOcclusionQuery") {
                Some(problem) => Err(problem),
                None if query_index >= set.count => Err(format!(
                    "queryIndex {query_index} is not below the set's {} queries",
                    set.count
                )),
                None => Ok(RenderCommand::BeginOcclusionQuery(query_index)),
            }
        }
    }
}

#[derive(Default)]
struct RenderTables {
    pipelines: Option<ReadGuard<'static, RenderPipelineEntry>>,
    bind_groups: Option<ReadGuard<'static, BindGroupEntry>>,
    buffers: Option<ReadGuard<'static, BufferEntry>>,
    bundles: Option<ReadGuard<'static, RenderBundleEntry>>,
}

impl RenderTables {
    fn clear(&mut self) {
        // why: parking_lot read locks deadlock on recursive read when a writer waits; missing() locks the id's table.
        self.pipelines = None;
        self.bind_groups = None;
        self.buffers = None;
        self.bundles = None;
    }

    fn pipeline(&mut self, id: Id) -> Result<wgpu::RenderPipeline, NativeError> {
        let table = self
            .pipelines
            .get_or_insert_with(registry::read_table::<RenderPipelineEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(entry.pipeline.clone());
        }
        self.clear();
        Err(registry::missing::<RenderPipelineEntry>(id))
    }

    fn bind_group(
        &mut self,
        id: Option<u32>,
    ) -> Result<Made<Option<wgpu::BindGroup>>, NativeError> {
        let Some(id) = id else {
            return Ok(Ok(None));
        };
        let table = self
            .bind_groups
            .get_or_insert_with(registry::read_table::<BindGroupEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(if entry.valid {
                Ok(Some(entry.bind_group.clone()))
            } else {
                Err("the bind group is invalid".into())
            });
        }
        self.clear();
        Err(registry::missing::<BindGroupEntry>(id))
    }

    fn buffer(&mut self, id: Id) -> Result<wgpu::Buffer, NativeError> {
        let table = self
            .buffers
            .get_or_insert_with(registry::read_table::<BufferEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(entry.buffer.clone());
        }
        self.clear();
        Err(registry::missing::<BufferEntry>(id))
    }

    fn bundle(&mut self, id: Id) -> Result<Option<(wgpu::RenderBundle, u64)>, NativeError> {
        let table = self
            .bundles
            .get_or_insert_with(registry::read_table::<RenderBundleEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(entry.bundle.clone().map(|b| (b, entry.draws)));
        }
        self.clear();
        Err(registry::missing::<RenderBundleEntry>(id))
    }
}

fn decode(
    batch: &mut Batch<'_>,
    offsets: &mut SmallVec<[u32; 32]>,
    device: Id,
    occlusion: Option<&QuerySetEntry>,
    tables: &mut RenderTables,
) -> Result<DecodedCommand<RenderCommand>, NativeError> {
    let header = batch.u32()?;
    let draw = |what, made: Made<DrawCommand>| (what, made.map(RenderCommand::Draw), 0..0);
    Ok(match header & op::MASK {
        op::SET_PIPELINE => {
            let pipeline = tables.pipeline(batch.u32()?)?;
            draw("setPipeline", Ok(DrawCommand::SetPipeline(pipeline)))
        }
        op::SET_BIND_GROUP => {
            let index = batch.u32()?;
            let group = if header & flag::HAS_GROUP != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let range = batch.offsets(offsets)?;
            let made = tables
                .bind_group(group)?
                .map(|g| DrawCommand::SetBindGroup(index, g, Offsets::default()));
            ("setBindGroup", made.map(RenderCommand::Draw), range)
        }
        op::SET_VERTEX_BUFFER => {
            let slot = batch.u32()?;
            let buffer = if header & flag::HAS_BUFFER != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let offset = batch.u64()?;
            let size = if header & flag::HAS_SIZE != 0 {
                Some(batch.u64()?)
            } else {
                None
            };
            let buffer = buffer.map(|id| tables.buffer(id)).transpose()?;
            let made = set_vertex_buffer_with(
                || {
                    tables.clear();
                    Ok(device)
                },
                slot,
                buffer,
                offset,
                size,
            )?;
            draw("setVertexBuffer", made)
        }
        op::SET_INDEX_BUFFER => {
            let buffer = batch.u32()?;
            let format = if header & flag::IS_UINT32 != 0 {
                wgpu::IndexFormat::Uint32
            } else {
                wgpu::IndexFormat::Uint16
            };
            let offset = batch.u64()?;
            let size = if header & flag::HAS_SIZE != 0 {
                Some(batch.u64()?)
            } else {
                None
            };
            let buffer = tables.buffer(buffer)?;
            draw(
                "setIndexBuffer",
                set_index_buffer_with(buffer, format, offset, size),
            )
        }
        op::DRAW => {
            let count = batch.u32()?;
            let instances = if header & flag::HAS_INSTANCE_COUNT != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let first = if header & flag::HAS_FIRST_VERTEX != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let first_instance = if header & flag::HAS_FIRST_INSTANCE != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            draw(
                "draw",
                Ok(draw_span(count, instances, first, first_instance)),
            )
        }
        op::DRAW_INDEXED => {
            let count = batch.u32()?;
            let instances = if header & flag::HAS_INSTANCE_COUNT != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let first = if header & flag::HAS_FIRST_INDEX != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let base_vertex = if header & flag::HAS_BASE_VERTEX != 0 {
                Some(batch.i32()?)
            } else {
                None
            };
            let first_instance = if header & flag::HAS_INDEXED_FIRST_INSTANCE != 0 {
                Some(batch.u32()?)
            } else {
                None
            };
            let made = draw_indexed_span(count, instances, first, base_vertex, first_instance);
            draw("drawIndexed", Ok(made))
        }
        op::DRAW_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.u64()?);
            let buffer = tables.buffer(buffer)?;
            draw("drawIndirect", draw_indirect_with(false, buffer, offset))
        }
        op::DRAW_INDEXED_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.u64()?);
            let buffer = tables.buffer(buffer)?;
            draw(
                "drawIndexedIndirect",
                draw_indirect_with(true, buffer, offset),
            )
        }
        op::SET_VIEWPORT => {
            let mut values = [0.0; 6];
            for value in &mut values {
                *value = batch.f32()?;
            }
            ("setViewport", viewport(values), 0..0)
        }
        op::SET_SCISSOR_RECT => {
            let rect = [batch.u32()?, batch.u32()?, batch.u32()?, batch.u32()?];
            (
                "setScissorRect",
                Ok(RenderCommand::SetScissorRect(rect)),
                0..0,
            )
        }
        op::SET_STENCIL_REFERENCE => {
            let reference = batch.u32()?;
            (
                "setStencilReference",
                Ok(RenderCommand::SetStencilReference(reference)),
                0..0,
            )
        }
        op::SET_BLEND_CONSTANT => {
            let color = wgpu::Color {
                r: batch.f64()?,
                g: batch.f64()?,
                b: batch.f64()?,
                a: batch.f64()?,
            };
            (
                "setBlendConstant",
                Ok(RenderCommand::SetBlendConstant(Box::new(color))),
                0..0,
            )
        }
        op::BEGIN_OCCLUSION_QUERY => {
            let query_index = batch.u32()?;
            (
                "beginOcclusionQuery",
                begin_occlusion_query(occlusion, query_index),
                0..0,
            )
        }
        op::END_OCCLUSION_QUERY => (
            "endOcclusionQuery",
            Ok(RenderCommand::EndOcclusionQuery),
            0..0,
        ),
        op::POP_DEBUG_GROUP => ("popDebugGroup", Ok(RenderCommand::PopDebugGroup), 0..0),
        op::EXECUTE_BUNDLES => {
            let count = batch.u32()? as usize;
            if count > batch.remaining() {
                return Err(NativeError::type_error("a pass command batch ended early"));
            }
            let mut out = Vec::with_capacity(count);
            let mut invalid = None;
            let mut draws = 0;
            for _ in 0..count {
                let id = batch.u32()?;
                match tables.bundle(id)? {
                    Some((b, bundle_draws)) => {
                        if invalid.is_none() {
                            out.push(b);
                            draws += bundle_draws;
                        }
                    }
                    None => {
                        invalid.get_or_insert(id);
                    }
                }
            }
            let made = match invalid {
                Some(id) => Err(format!("render bundle {id} is invalid")),
                None => Ok(RenderCommand::ExecuteBundles(out.into_boxed_slice(), draws)),
            };
            ("executeBundles", made, 0..0)
        }
        _ => return Err(unknown_op(header)),
    })
}

fn encode(pass: Id, commands: &[u8], end: bool) -> Result<(), NativeError> {
    let (device, occlusion) = registry::with(pass, |p: &RenderPassEntry| {
        (p.device, p.target.occlusion.clone())
    })?;
    let (decoded, failed) = {
        let mut tables = RenderTables::default();
        decode_batch(commands, |batch, offsets| {
            decode(batch, offsets, device, occlusion.as_ref(), &mut tables)
        })
    };
    let mut late = Late::new();
    let outcome = registry::with_mut::<RenderPassEntry, _>(pass, |p| {
        if end && failed.is_none() {
            if p.ended {
                record_batch(p, decoded, &mut late);
                EndOutcome::AlreadyEnded
            } else if p.commands.is_empty() {
                EndOutcome::Ended(p.end_direct(decoded))
            } else {
                record_batch(p, decoded, &mut late);
                EndOutcome::Ended(p.end())
            }
        } else {
            record_batch(p, decoded, &mut late);
            EndOutcome::Open
        }
    })?;
    report_ended::<RenderPassEntry>(device, &late)?;
    if let Some(e) = failed {
        return Err(e);
    }
    match outcome {
        EndOutcome::Open => Ok(()),
        EndOutcome::Ended(ended) => ended.replay(),
        EndOutcome::AlreadyEnded => {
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
            Ok(begin_occlusion_query(set.as_ref(), query_index))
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
            let mut draws = 0;
            for id in bundles {
                let entry = registry::get::<RenderBundleEntry>(id)?;
                match entry.bundle {
                    Some(b) => out.push(b),
                    None => return Ok(Err(format!("render bundle {id} is invalid"))),
                }
                draws += entry.draws;
            }
            Ok(Ok(RenderCommand::ExecuteBundles(
                out.into_boxed_slice(),
                draws,
            )))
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

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    fn push_u64(ops: &mut Vec<u32>, value: u64) {
        ops.push(value as u32);
        ops.push((value >> 32) as u32);
    }

    fn push_f64(ops: &mut Vec<u32>, value: f64) {
        let bytes = value.to_ne_bytes();
        ops.push(u32::from_ne_bytes(bytes[..4].try_into().unwrap()));
        ops.push(u32::from_ne_bytes(bytes[4..].try_into().unwrap()));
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
        let batches = [
            vec![op::SET_PIPELINE, pass],
            vec![op::SET_BIND_GROUP | flag::HAS_GROUP, 0, pass, 0],
            vec![op::SET_VERTEX_BUFFER | flag::HAS_BUFFER, 0, pass, 0, 0],
            vec![op::SET_INDEX_BUFFER, pass, 0, 0],
            vec![op::DRAW_INDIRECT, pass, 0, 0],
            vec![op::EXECUTE_BUNDLES, 1, pass],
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
        let mut ops = Vec::new();
        for i in 0..8u32 {
            ops.extend([
                op::SET_BIND_GROUP | flag::HAS_GROUP,
                0,
                group,
                2,
                256 * i,
                512,
            ]);
            ops.extend([op::DRAW, 3]);
            ops.extend([op::SET_SCISSOR_RECT, 0, 0, 4, 4]);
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

    #[test]
    fn packed_u32_batch_preserves_boundaries_and_rejects_malformed_input() {
        use serde_json::json;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device, queue, Some(adapter));
        let buffer_id = crate::api::buffer::WgpuBuffer::create(
            device_id,
            json!({ "size": 64, "usage": 0x10 | 0x20 | 0x100 }),
        )
        .unwrap();
        let pass = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        assert_eq!(
            encode(pass, &[1, 2, 3], false).unwrap_err().name,
            crate::error::ErrorName::TypeError
        );
        assert_eq!(
            encode(pass, &words(&[op::EXECUTE_BUNDLES, 5, 1]), false)
                .unwrap_err()
                .name,
            crate::error::ErrorName::TypeError
        );

        let mut ops = vec![
            op::DRAW | flag::HAS_INSTANCE_COUNT | flag::HAS_FIRST_VERTEX | flag::HAS_FIRST_INSTANCE,
            0,
            u32::MAX,
            u32::MAX,
            0,
            op::DRAW | flag::HAS_FIRST_INSTANCE,
            3,
            u32::MAX,
            op::DRAW_INDEXED
                | flag::HAS_INSTANCE_COUNT
                | flag::HAS_FIRST_INDEX
                | flag::HAS_BASE_VERTEX
                | flag::HAS_INDEXED_FIRST_INSTANCE,
            0,
            u32::MAX,
            u32::MAX,
            i32::MIN as u32,
            0,
            op::DRAW_INDEXED | flag::HAS_BASE_VERTEX,
            3,
            (-1i32) as u32,
            op::SET_INDEX_BUFFER | flag::IS_UINT32 | flag::HAS_SIZE,
            buffer_id,
        ];
        push_u64(&mut ops, 4);
        push_u64(&mut ops, 16);
        ops.extend([
            op::SET_VIEWPORT,
            0.25f32.to_bits(),
            0.5f32.to_bits(),
            8.5f32.to_bits(),
            4.25f32.to_bits(),
            0.1f32.to_bits(),
            0.9f32.to_bits(),
            op::SET_BLEND_CONSTANT,
        ]);
        for c in [0.125f64, 0.25, 0.5, 0.75] {
            push_f64(&mut ops, c);
        }
        ops.push(op::SET_BLEND_CONSTANT);
        for c in [0.25f64, 0.375, 0.625, 1.0] {
            push_f64(&mut ops, c);
        }
        encode(pass, &words(&ops), false).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass, |p| {
            assert_eq!(p.error, None);
            assert_eq!(p.commands.len(), 8);
            assert!(matches!(
                &p.commands[0],
                RenderCommand::Draw(DrawCommand::Draw(v, i))
                    if *v == (u32::MAX..u32::MAX) && *i == (0..u32::MAX)
            ));
            assert!(matches!(
                &p.commands[1],
                RenderCommand::Draw(DrawCommand::Draw(v, i))
                    if *v == (0..3) && *i == (u32::MAX..u32::MAX)
            ));
            assert!(matches!(
                &p.commands[2],
                RenderCommand::Draw(DrawCommand::DrawIndexed(idx, base, i))
                    if *idx == (u32::MAX..u32::MAX) && *base == i32::MIN && *i == (0..u32::MAX)
            ));
            assert!(matches!(
                &p.commands[3],
                RenderCommand::Draw(DrawCommand::DrawIndexed(idx, base, i))
                    if *idx == (0..3) && *base == -1 && *i == (0..1)
            ));
            assert!(matches!(
                &p.commands[4],
                RenderCommand::Draw(DrawCommand::SetIndexBuffer(_, wgpu::IndexFormat::Uint32, range))
                    if *range == (4..20)
            ));
            assert!(matches!(
                &p.commands[5],
                RenderCommand::SetViewport(v)
                    if v.map(f32::to_bits)
                        == [0.25f32, 0.5, 8.5, 4.25, 0.1, 0.9].map(f32::to_bits)
            ));
            assert!(matches!(
                &p.commands[6],
                RenderCommand::SetBlendConstant(c)
                    if (c.r, c.g, c.b, c.a) == (0.125, 0.25, 0.5, 0.75)
            ));
            assert!(matches!(
                &p.commands[7],
                RenderCommand::SetBlendConstant(c)
                    if (c.r, c.g, c.b, c.a) == (0.25, 0.375, 0.625, 1.0)
            ));
        })
        .unwrap();

        let big_offset = (1u64 << 32) + 4;
        let pass_off = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        let mut indirect_ops = vec![op::DRAW_INDIRECT, buffer_id];
        push_u64(&mut indirect_ops, big_offset);
        encode(pass_off, &words(&indirect_ops), false).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass_off, |p| {
            assert!(
                p.error
                    .as_deref()
                    .unwrap_or("")
                    .contains(&big_offset.to_string())
            );
        })
        .unwrap();

        let pass_vb = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        let mut vb_ops = vec![op::SET_VERTEX_BUFFER | flag::HAS_BUFFER, 0, buffer_id];
        push_u64(&mut vb_ops, big_offset);
        encode(pass_vb, &words(&vb_ops), false).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass_vb, |p| {
            assert!(
                p.error
                    .as_deref()
                    .unwrap_or("")
                    .contains(&big_offset.to_string())
            );
        })
        .unwrap();

        for id in [pass_vb, pass_off, pass, buffer_id, device_id] {
            registry::release(id);
        }
    }

    #[test]
    fn new_opcodes_decode_record_and_coalesce_read_locks() {
        use crate::api::command_encoder::WgpuCommandEncoder;
        use serde_json::json;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Occlusion,
            count: 2,
        });
        let query_set_id = registry::insert(QuerySetEntry {
            query_set,
            device: device_id,
            ty: wgpu::QueryType::Occlusion,
            count: 2,
            valid: true,
            destroyed: std::sync::Arc::default(),
        });
        let bundle = device
            .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                label: None,
                color_formats: &[Some(wgpu::TextureFormat::Rgba8Unorm)],
                depth_stencil: None,
                sample_count: 1,
                multiview: None,
            })
            .finish(&wgpu::RenderBundleDescriptor { label: None });
        let bundle_id = registry::insert(RenderBundleEntry {
            bundle: Some(bundle),
            device: device_id,
            draws: 0,
        });
        let invalid_bundle = registry::insert(RenderBundleEntry {
            bundle: None,
            device: device_id,
            draws: 0,
        });
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view_id = registry::insert(crate::api::texture_view::TextureViewEntry {
            view: tex.create_view(&Default::default()),
            device: device_id,
            frame_of: None,
        });
        let encoder = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_render_pass(
            encoder,
            json!({
                "colorAttachments": [{ "view": view_id, "loadOp": "clear", "storeOp": "store" }],
                "occlusionQuerySet": query_set_id
            }),
        )
        .unwrap();
        let mut ops = vec![op::SET_BLEND_CONSTANT];
        for c in [0.25f64, 0.5, 0.75, 1.0] {
            push_f64(&mut ops, c);
        }
        ops.extend([
            op::BEGIN_OCCLUSION_QUERY,
            0,
            op::END_OCCLUSION_QUERY,
            op::EXECUTE_BUNDLES,
            1,
            bundle_id,
            op::POP_DEBUG_GROUP,
        ]);
        encode(pass, &words(&ops), false).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass, |p| {
            assert_eq!(p.error, None);
            assert_eq!(p.commands.len(), 5);
            assert!(matches!(
                &p.commands[0],
                RenderCommand::SetBlendConstant(c) if (c.r, c.g, c.b, c.a) == (0.25, 0.5, 0.75, 1.0)
            ));
            assert!(matches!(
                p.commands[1],
                RenderCommand::BeginOcclusionQuery(0)
            ));
            assert!(matches!(p.commands[2], RenderCommand::EndOcclusionQuery));
            assert!(matches!(&p.commands[3], RenderCommand::ExecuteBundles(b, _) if b.len() == 1));
            assert!(matches!(p.commands[4], RenderCommand::PopDebugGroup));
        })
        .unwrap();

        let bad_bundle_ops = [
            op::EXECUTE_BUNDLES,
            2,
            invalid_bundle,
            bundle_id,
            op::SET_STENCIL_REFERENCE,
            3,
        ];
        encode(pass, &words(&bad_bundle_ops), false).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass, |p| {
            assert!(p.error.as_deref().unwrap_or("").contains("is invalid"));
            assert_eq!(p.commands.len(), 6);
            assert!(matches!(
                p.commands[5],
                RenderCommand::SetStencilReference(3)
            ));
        })
        .unwrap();

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs() -> @builtin(position) vec4f { return vec4f(0.0); }".into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline_id = registry::insert(RenderPipelineEntry {
            pipeline: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: None,
                multiview_mask: None,
                cache: None,
            }),
            device: device_id,
        });
        let group_id = registry::insert(BindGroupEntry {
            bind_group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[],
            }),
            device: device_id,
            valid: true,
        });
        let buffer_id = crate::api::buffer::WgpuBuffer::create(
            device_id,
            json!({ "size": 64, "usage": 0x10 | 0x20 | 0x100 }),
        )
        .unwrap();
        let pass2 = registry::insert(RenderPassEntry::new(
            device_id,
            0,
            OwnedRenderPass::empty(),
            None,
        ));
        let mut many = Vec::new();
        for _ in 0..8 {
            many.extend([op::SET_PIPELINE, pipeline_id]);
            many.extend([op::SET_BIND_GROUP | flag::HAS_GROUP, 0, group_id, 0]);
            many.extend([
                op::SET_VERTEX_BUFFER | flag::HAS_BUFFER | flag::HAS_SIZE,
                0,
                buffer_id,
                0,
                0,
                16,
                0,
            ]);
            many.extend([
                op::SET_INDEX_BUFFER | flag::HAS_SIZE,
                buffer_id,
                0,
                0,
                16,
                0,
            ]);
            many.extend([op::DRAW_INDIRECT, buffer_id, 0, 0]);
            many.extend([op::EXECUTE_BUNDLES, 1, bundle_id]);
        }
        let many_bytes = words(&many);
        let read_before = registry::locks_taken().0;
        encode(pass2, &many_bytes, false).unwrap();
        assert_eq!(registry::locks_taken().0 - read_before, 5);

        let encoder_direct = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_direct = WgpuCommandEncoder::begin_render_pass(
            encoder_direct,
            json!({
                "colorAttachments": [{ "view": view_id, "loadOp": "clear", "storeOp": "store" }]
            }),
        )
        .unwrap();
        let mut direct_ops = vec![op::SET_BLEND_CONSTANT];
        for c in [0.0f64, 1.0, 0.0, 1.0] {
            push_f64(&mut direct_ops, c);
        }
        direct_ops.extend([
            op::SET_STENCIL_REFERENCE,
            2,
            op::SET_SCISSOR_RECT,
            0,
            0,
            4,
            4,
        ]);
        encode(pass_direct, &words(&direct_ops), true).unwrap();
        registry::with_mut::<RenderPassEntry, _>(pass_direct, |p| {
            assert!(p.ended);
            assert_eq!(p.commands.capacity(), 0);
            assert_eq!(p.offsets.capacity(), 0);
        })
        .unwrap();
        registry::with_mut::<command_encoder::CommandEncoderEntry, _>(encoder_direct, |e| {
            assert_eq!(e.invalid, None);
        })
        .unwrap();

        let encoder_err = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_err = WgpuCommandEncoder::begin_render_pass(
            encoder_err,
            json!({
                "colorAttachments": [{ "view": view_id, "loadOp": "clear", "storeOp": "store" }]
            }),
        )
        .unwrap();
        let err_ops = [op::BEGIN_OCCLUSION_QUERY, 0];
        encode(pass_err, &words(&err_ops), true).unwrap();
        registry::with_mut::<command_encoder::CommandEncoderEntry, _>(encoder_err, |e| {
            assert!(
                e.invalid
                    .as_deref()
                    .unwrap_or("")
                    .contains("occlusionQuerySet")
            );
        })
        .unwrap();

        for id in [
            pass_err,
            encoder_err,
            pass_direct,
            encoder_direct,
            pass2,
            buffer_id,
            group_id,
            pipeline_id,
            pass,
            encoder,
            view_id,
            invalid_bundle,
            bundle_id,
            query_set_id,
            device_id,
        ] {
            registry::release(id);
        }
    }
}
