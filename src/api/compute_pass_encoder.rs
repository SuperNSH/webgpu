use nsh_core::prelude::*;
use smallvec::SmallVec;

use crate::{
    api::{
        buffer::BufferEntry,
        command_encoder::{self, OwnedComputePass},
        compute_pipeline::ComputePipelineEntry,
        device::DeviceEntry,
        render_pass_encoder::{
            Command, DecodedBatch, DecodedCommand, EndOutcome, EndedCommands, Late, Made, Offsets,
            Recording, decode_batch, finalize_decoded, immediates, record, record_batch,
            report_ended,
        },
    },
    bytes::{Batch, Bytes, DynamicOffsets, flag, op, unknown_op},
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id, ReadGuard},
};

pub(crate) enum ComputeCommand {
    SetPipeline(wgpu::ComputePipeline),
    SetBindGroup(u32, Option<wgpu::BindGroup>, Offsets),
    Dispatch(u32, u32, u32),
    DispatchIndirect(wgpu::Buffer, u64),
    SetImmediates(u32, Box<[u8]>),
    PushDebugGroup(Box<str>),
    PopDebugGroup,
    InsertDebugMarker(Box<str>),
}

impl Command for ComputeCommand {
    fn bind_offsets(&mut self) -> Option<&mut Offsets> {
        match self {
            ComputeCommand::SetBindGroup(_, _, offsets) => Some(offsets),
            _ => None,
        }
    }
}

fn replay(pass: &mut wgpu::ComputePass<'_>, commands: &[ComputeCommand], offsets: &[u32]) {
    for command in commands {
        replay_command(pass, command, offsets);
    }
}

pub struct ComputePassEntry {
    pub device: Id,
    pub encoder: Id,
    target: Option<OwnedComputePass>,
    commands: Vec<ComputeCommand>,
    offsets: Vec<u32>,
    error: Option<String>,
    ended: bool,
}

impl ComputePassEntry {
    pub(crate) fn new(
        device: Id,
        encoder: Id,
        target: OwnedComputePass,
        error: Option<String>,
    ) -> Self {
        Self {
            device,
            encoder,
            target: Some(target),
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
            target: self.target.take(),
        }
    }

    fn end_direct(&mut self, decoded: DecodedBatch<ComputeCommand>) -> EndedPass {
        self.ended = true;
        EndedPass {
            encoder: self.encoder,
            error: self.error.take(),
            commands: EndedCommands::Direct(Box::new(decoded)),
            target: self.target.take(),
        }
    }
}

struct EndedPass {
    encoder: Id,
    error: Option<String>,
    commands: EndedCommands<ComputeCommand>,
    target: Option<OwnedComputePass>,
}

fn replay_command(pass: &mut wgpu::ComputePass<'_>, command: &ComputeCommand, offsets: &[u32]) {
    match command {
        ComputeCommand::SetPipeline(p) => pass.set_pipeline(p),
        ComputeCommand::SetBindGroup(i, g, o) => pass.set_bind_group(*i, g.as_ref(), o.of(offsets)),
        ComputeCommand::Dispatch(x, y, z) => pass.dispatch_workgroups(*x, *y, *z),
        ComputeCommand::DispatchIndirect(b, o) => pass.dispatch_workgroups_indirect(b, *o),
        ComputeCommand::SetImmediates(o, d) => pass.set_immediates(*o, d),
        ComputeCommand::PushDebugGroup(l) => pass.push_debug_group(l),
        ComputeCommand::PopDebugGroup => pass.pop_debug_group(),
        ComputeCommand::InsertDebugMarker(l) => pass.insert_debug_marker(l),
    }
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
                command_encoder::unlock(encoder, error, |e| {
                    if let Some(target) = &target {
                        target.run(e, |p| replay(p, &commands, &offsets));
                    }
                })
            }
            EndedCommands::Direct(mut decoded) => {
                finalize_decoded(&mut error, &mut decoded.commands);
                command_encoder::unlock(encoder, error, |e| {
                    if let Some(target) = &target {
                        target.run(e, |p| {
                            for (_, made, _) in &decoded.commands {
                                if let Ok(command) = made {
                                    replay_command(p, command, &decoded.offsets);
                                }
                            }
                        });
                    }
                })
            }
        }
    }
}

fn set_pipeline(pipeline: u32) -> Result<Made<ComputeCommand>, NativeError> {
    registry::with(pipeline, |p: &ComputePipelineEntry| {
        Ok(ComputeCommand::SetPipeline(p.pipeline.clone()))
    })
}

fn set_bind_group(index: u32, group: Option<u32>) -> Result<Made<ComputeCommand>, NativeError> {
    Ok(crate::api::render_pass_encoder::bind_group(group)?
        .map(|g| ComputeCommand::SetBindGroup(index, g, Offsets::default())))
}

fn dispatch_indirect_with(buffer: wgpu::Buffer, offset: u64) -> Made<ComputeCommand> {
    if !offset.is_multiple_of(4) || offset.checked_add(12).is_none_or(|e| e > buffer.size()) {
        return Err(format!(
            "indirectOffset {offset} must be a multiple of 4 with 12 bytes of arguments inside the buffer's {} bytes",
            buffer.size()
        ));
    }
    Ok(ComputeCommand::DispatchIndirect(buffer, offset))
}

fn dispatch_indirect(buffer: u32, offset: f64) -> Result<Made<ComputeCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("indirectOffset", offset)?;
    let buffer = registry::with(buffer, |b: &BufferEntry| b.buffer.clone())?;
    Ok(dispatch_indirect_with(buffer, offset))
}

#[derive(Default)]
struct ComputeTables {
    pipelines: Option<ReadGuard<'static, ComputePipelineEntry>>,
    bind_groups: Option<ReadGuard<'static, crate::api::bind_group::BindGroupEntry>>,
    buffers: Option<ReadGuard<'static, BufferEntry>>,
}

impl ComputeTables {
    fn clear(&mut self) {
        // why: parking_lot read locks deadlock on recursive read when a writer waits; missing() locks the id's table.
        self.pipelines = None;
        self.bind_groups = None;
        self.buffers = None;
    }

    fn pipeline(&mut self, id: Id) -> Result<wgpu::ComputePipeline, NativeError> {
        let table = self
            .pipelines
            .get_or_insert_with(registry::read_table::<ComputePipelineEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(entry.pipeline.clone());
        }
        self.clear();
        Err(registry::missing::<ComputePipelineEntry>(id))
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
            .get_or_insert_with(registry::read_table::<crate::api::bind_group::BindGroupEntry>);
        if let Some(entry) = table.get(id) {
            return Ok(if entry.valid {
                Ok(Some(entry.bind_group.clone()))
            } else {
                Err("the bind group is invalid".into())
            });
        }
        self.clear();
        Err(registry::missing::<crate::api::bind_group::BindGroupEntry>(
            id,
        ))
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
}

fn decode(
    batch: &mut Batch<'_>,
    offsets: &mut SmallVec<[u32; 32]>,
    tables: &mut ComputeTables,
) -> Result<DecodedCommand<ComputeCommand>, NativeError> {
    let header = batch.u32()?;
    Ok(match header & op::MASK {
        op::SET_PIPELINE => (
            "setPipeline",
            Ok(ComputeCommand::SetPipeline(tables.pipeline(batch.u32()?)?)),
            0..0,
        ),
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
                .map(|g| ComputeCommand::SetBindGroup(index, g, Offsets::default()));
            ("setBindGroup", made, range)
        }
        op::DISPATCH => {
            let x = batch.u32()?;
            let y = if header & flag::HAS_Y != 0 {
                batch.u32()?
            } else {
                1
            };
            let z = if header & flag::HAS_Z != 0 {
                batch.u32()?
            } else {
                1
            };
            let dispatch = ComputeCommand::Dispatch(x, y, z);
            ("dispatchWorkgroups", Ok(dispatch), 0..0)
        }
        op::DISPATCH_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.u64()?);
            let buffer = tables.buffer(buffer)?;
            (
                "dispatchWorkgroupsIndirect",
                dispatch_indirect_with(buffer, offset),
                0..0,
            )
        }
        op::POP_DEBUG_GROUP => ("popDebugGroup", Ok(ComputeCommand::PopDebugGroup), 0..0),
        _ => return Err(unknown_op(header)),
    })
}

fn encode(pass: Id, commands: &[u8], end: bool) -> Result<(), NativeError> {
    let device = registry::with(pass, |p: &ComputePassEntry| p.device)?;
    let (decoded, failed) = {
        let mut tables = ComputeTables::default();
        decode_batch(commands, |batch, offsets| {
            decode(batch, offsets, &mut tables)
        })
    };
    let mut late = Late::new();
    let outcome = registry::with_mut::<ComputePassEntry, _>(pass, |p| {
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
    report_ended::<ComputePassEntry>(device, &late)?;
    if let Some(e) = failed {
        return Err(e);
    }
    match outcome {
        EndOutcome::Open => Ok(()),
        EndOutcome::Ended(ended) => ended.replay(),
        EndOutcome::AlreadyEnded => {
            DeviceEntry::get(device)?.report(
                GpuErrorKind::Validation,
                "end: the compute pass has already ended",
            );
            Ok(())
        }
    }
}

impl Recording for ComputePassEntry {
    type Command = ComputeCommand;
    const KIND: &'static str = "compute pass";
    fn device(&self) -> Id {
        self.device
    }
    fn ended(&self) -> bool {
        self.ended
    }
    fn commands(&mut self) -> &mut Vec<ComputeCommand> {
        &mut self.commands
    }
    fn offsets(&mut self) -> &mut Vec<u32> {
        &mut self.offsets
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
}

fn rec(
    pass: u32,
    what: &str,
    make: impl FnOnce() -> Result<Made<ComputeCommand>, NativeError>,
) -> Result<(), String> {
    guard(|| record::<ComputePassEntry>(pass, what, &[], make))
}

#[module]
pub struct WgpuComputePassEncoder;

#[module]
impl WgpuComputePassEncoder {
    pub fn encode(pass: u32, commands: Bytes) -> Result<(), String> {
        guard(|| encode(pass, &commands.0, false))
    }

    pub fn encode_and_end(pass: u32, commands: Bytes) -> Result<(), String> {
        guard(|| encode(pass, &commands.0, true))
    }

    pub fn set_pipeline(pass: u32, pipeline: u32) -> Result<(), String> {
        rec(pass, "setPipeline", || set_pipeline(pipeline))
    }

    pub fn set_bind_group(
        pass: u32,
        index: u32,
        bind_group: Option<u32>,
        dynamic_offsets: DynamicOffsets,
    ) -> Result<(), String> {
        guard(|| {
            record::<ComputePassEntry>(pass, "setBindGroup", &dynamic_offsets.0, || {
                set_bind_group(index, bind_group)
            })
        })
    }

    pub fn dispatch_workgroups(
        pass: u32,
        workgroup_count_x: u32,
        workgroup_count_y: Option<u32>,
        workgroup_count_z: Option<u32>,
    ) -> Result<(), String> {
        rec(pass, "dispatchWorkgroups", || {
            Ok(Ok(ComputeCommand::Dispatch(
                workgroup_count_x,
                workgroup_count_y.unwrap_or(1),
                workgroup_count_z.unwrap_or(1),
            )))
        })
    }

    pub fn dispatch_workgroups_indirect(
        pass: u32,
        indirect_buffer: u32,
        indirect_offset: f64,
    ) -> Result<(), String> {
        rec(pass, "dispatchWorkgroupsIndirect", || {
            dispatch_indirect(indirect_buffer, indirect_offset)
        })
    }

    pub fn set_immediates(pass: u32, range_offset: u32, data: Bytes) -> Result<(), String> {
        rec(pass, "setImmediates", || {
            Ok(immediates(range_offset, data).map(|(o, d)| ComputeCommand::SetImmediates(o, d)))
        })
    }

    pub fn push_debug_group(pass: u32, group_label: String) -> Result<(), String> {
        rec(pass, "pushDebugGroup", || {
            Ok(Ok(ComputeCommand::PushDebugGroup(group_label.into())))
        })
    }

    pub fn pop_debug_group(pass: u32) -> Result<(), String> {
        rec(pass, "popDebugGroup", || {
            Ok(Ok(ComputeCommand::PopDebugGroup))
        })
    }

    pub fn insert_debug_marker(pass: u32, marker_label: String) -> Result<(), String> {
        rec(pass, "insertDebugMarker", || {
            Ok(Ok(ComputeCommand::InsertDebugMarker(marker_label.into())))
        })
    }

    pub fn end(pass: u32) -> Result<(), String> {
        guard(|| encode(pass, &[], true))
    }
}

#[cfg(test)]
mod tests {
    use crate::api::bind_group::BindGroupEntry;
    use serde_json::json;

    use super::*;
    use crate::api::{buffer::WgpuBuffer, command_encoder::WgpuCommandEncoder, queue::WgpuQueue};

    fn device() -> (Id, wgpu::Device) {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = crate::instance::test_device(&adapter);
        (DeviceEntry::register(device.clone(), queue, None), device)
    }

    fn buffer(device: Id, usage: u32, bytes: &[u8]) -> (Id, wgpu::Buffer) {
        let id = WgpuBuffer::create(device, json!({ "size": bytes.len(), "usage": usage | 0x8 }))
            .unwrap();
        WgpuQueue::write_buffer(device, id, 0.0, Bytes(bytes.to_vec())).unwrap();
        (id, registry::get::<BufferEntry>(id).unwrap().buffer.clone())
    }

    fn read(device: &wgpu::Device, queue_device: Id, buffer: Id, size: u64) -> Vec<u8> {
        let out =
            WgpuBuffer::create(queue_device, json!({ "size": size, "usage": 0x1 | 0x8 })).unwrap();
        let encoder = WgpuCommandEncoder::create(queue_device, json!(null)).unwrap();
        WgpuCommandEncoder::copy_buffer_to_buffer(
            encoder,
            buffer,
            0.0,
            out,
            0.0,
            Some(size as f64),
        )
        .unwrap();
        let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
        WgpuQueue::submit(queue_device, vec![commands]).unwrap();
        let out = registry::get::<BufferEntry>(out).unwrap().buffer.clone();
        out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = out
            .slice(..)
            .get_mapped_range()
            .expect("a read mapping")
            .to_vec();
        out.unmap();
        bytes
    }

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }

    const MATMUL: &str = "
struct Matrix { size : vec2<f32>, numbers: array<f32> }
@group(0) @binding(0) var<storage, read> firstMatrix : Matrix;
@group(0) @binding(1) var<storage, read> secondMatrix : Matrix;
@group(0) @binding(2) var<storage, read_write> resultMatrix : Matrix;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) global_id : vec3<u32>) {
  if (global_id.x >= u32(firstMatrix.size.x) || global_id.y >= u32(secondMatrix.size.y)) { return; }
  resultMatrix.size = vec2(firstMatrix.size.x, secondMatrix.size.y);
  let resultCell = vec2(global_id.x, global_id.y);
  var result = 0.0;
  for (var i = 0u; i < u32(firstMatrix.size.y); i = i + 1u) {
    let a = i + resultCell.x * u32(firstMatrix.size.y);
    let b = resultCell.y + i * u32(secondMatrix.size.y);
    result = result + firstMatrix.numbers[a] * secondMatrix.numbers[b];
  }
  let index = resultCell.y + resultCell.x * u32(secondMatrix.size.y);
  resultMatrix.numbers[index] = result;
}";

    #[test]
    fn matrix_multiplication_direct_and_indirect() {
        let (device, wgpu_device) = device();
        let m = |seed: u32| -> Vec<f32> {
            let mut v = vec![16.0, 16.0];
            let mut x = seed;
            for _ in 0..256 {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                v.push((x >> 16) as f32 / 65536.0);
            }
            v
        };
        let (m1, m2) = (m(1), m(2));
        let bytes = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
        let (_, a) = buffer(device, 0x80, &bytes(&m1));
        let (_, b) = buffer(device, 0x80, &bytes(&m2));
        let size = 4 * 258;
        let (result_id, result) = buffer(device, 0x80 | 0x4, &vec![0; size]);
        let indirect_supported = crate::instance::request_adapter(&Default::default())
            .expect("an adapter")
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let scope = wgpu_device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (indirect_id, _) = buffer(device, 0x100, &[2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0]);
        let refused = pollster::block_on(scope.pop());
        assert_eq!(refused.is_none(), indirect_supported, "{refused:?}");
        let module = wgpu_device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(MATMUL.into()),
        });
        let pipeline = wgpu_device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = wgpu_device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: a.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: b.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: result.as_entire_binding(),
                },
            ],
        });
        let pipeline = registry::insert(ComputePipelineEntry { pipeline, device });
        let group = registry::insert(BindGroupEntry {
            bind_group: group,
            device,
            valid: true,
        });
        let ways: &[bool] = if indirect_supported {
            &[false, true]
        } else {
            &[false]
        };
        for &indirect in ways {
            let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
            WgpuCommandEncoder::clear_buffer(encoder, result_id, None, None).unwrap();
            let pass =
                WgpuCommandEncoder::begin_compute_pass(encoder, json!({ "label": "matmul" }))
                    .unwrap();
            WgpuComputePassEncoder::set_pipeline(pass, pipeline).unwrap();
            WgpuComputePassEncoder::set_bind_group(pass, 0, Some(group), DynamicOffsets::default())
                .unwrap();
            WgpuComputePassEncoder::push_debug_group(pass, "dispatch".into()).unwrap();
            if indirect {
                WgpuComputePassEncoder::dispatch_workgroups_indirect(pass, indirect_id, 0.0)
                    .unwrap();
            } else {
                WgpuComputePassEncoder::dispatch_workgroups(pass, 2, Some(2), None).unwrap();
            }
            WgpuComputePassEncoder::pop_debug_group(pass).unwrap();
            WgpuComputePassEncoder::end(pass).unwrap();
            let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
            WgpuQueue::submit(device, vec![commands]).unwrap();
            let out = floats(&read(&wgpu_device, device, result_id, size as u64));
            assert_eq!(out.len(), 258);
            assert_eq!(&out[..2], &[16.0, 16.0]);
            for i in 0..16 {
                for j in 0..16 {
                    let expected: f32 = (0..16)
                        .map(|k| m1[2 + i * 16 + k] * m2[2 + k * 16 + j])
                        .sum();
                    assert!(
                        (out[2 + i * 16 + j] - expected).abs() < 1e-4,
                        "indirect={indirect} ({i}, {j})"
                    );
                }
            }
        }
    }

    #[test]
    fn dynamic_offsets_reach_the_shader() {
        let (device, wgpu_device) = device();
        let mut uniforms = vec![0u8; 512];
        uniforms[256..260].copy_from_slice(&42u32.to_le_bytes());
        uniforms[0..4].copy_from_slice(&7u32.to_le_bytes());
        let (_, uniform) = buffer(device, 0x40, &uniforms);
        let (out_id, out) = buffer(device, 0x80 | 0x4, &[0; 4]);
        let module = wgpu_device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var<uniform> u: u32;
                 @group(0) @binding(1) var<storage, read_write> o: u32;
                 @compute @workgroup_size(1) fn main() { o = u; }"
                    .into(),
            ),
        });
        let layout = wgpu_device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = wgpu_device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = wgpu_device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = wgpu_device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform,
                        offset: 0,
                        size: std::num::NonZeroU64::new(4),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let pipeline = registry::insert(ComputePipelineEntry { pipeline, device });
        let group = registry::insert(BindGroupEntry {
            bind_group: group,
            device,
            valid: true,
        });
        for (offset, expected) in [(256, 42u32), (0, 7)] {
            let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
            let pass = WgpuCommandEncoder::begin_compute_pass(encoder, json!(null)).unwrap();
            WgpuComputePassEncoder::set_pipeline(pass, pipeline).unwrap();
            WgpuComputePassEncoder::set_bind_group(
                pass,
                0,
                Some(group),
                DynamicOffsets([offset].into_iter().collect()),
            )
            .unwrap();
            WgpuComputePassEncoder::dispatch_workgroups(pass, 1, None, None).unwrap();
            WgpuComputePassEncoder::end(pass).unwrap();
            let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
            WgpuQueue::submit(device, vec![commands]).unwrap();
            assert_eq!(
                read(&wgpu_device, device, out_id, 4),
                expected.to_le_bytes()
            );
        }
    }
    fn words(ops: &[u32]) -> Vec<u8> {
        ops.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn a_batch_naming_its_own_pass_as_a_resource_is_a_type_error() {
        let (device_id, _device) = device();
        let encoder = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_compute_pass(encoder, json!(null)).unwrap();
        let batches = [
            vec![op::SET_PIPELINE, pass],
            vec![op::SET_BIND_GROUP | flag::HAS_GROUP, 0, pass, 0],
            vec![op::DISPATCH_INDIRECT, pass, 0, 0],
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
        for id in [pass, encoder, device_id] {
            registry::release(id);
        }
    }

    #[test]
    fn pop_debug_group_direct_replay_and_read_lock_coalescing() {
        let (device_id, wgpu_device) = device();
        let (indirect_id, _) = buffer(device_id, 0x100, &[1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        let module = wgpu_device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
        });
        let layout = wgpu_device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let pipeline_layout = wgpu_device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = registry::insert(ComputePipelineEntry {
            pipeline: wgpu_device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            }),
            device: device_id,
        });
        let group = registry::insert(BindGroupEntry {
            bind_group: wgpu_device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[],
            }),
            device: device_id,
            valid: true,
        });
        let encoder = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_compute_pass(encoder, json!(null)).unwrap();
        let mut ops = Vec::new();
        for _ in 0..8 {
            ops.extend([op::SET_PIPELINE, pipeline]);
            ops.extend([op::SET_BIND_GROUP | flag::HAS_GROUP, 0, group, 0]);
            ops.extend([op::DISPATCH_INDIRECT, indirect_id, 0, 0]);
            ops.extend([op::DISPATCH, 1]);
        }
        ops.push(op::POP_DEBUG_GROUP);
        let bytes = words(&ops);
        let read_before = registry::locks_taken().0;
        encode(pass, &bytes, false).unwrap();
        assert_eq!(registry::locks_taken().0 - read_before, 4);
        registry::with_mut::<ComputePassEntry, _>(pass, |p| {
            assert_eq!(p.commands.len(), 33);
            assert!(matches!(p.commands[32], ComputeCommand::PopDebugGroup));
        })
        .unwrap();

        let enc_direct = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_direct = WgpuCommandEncoder::begin_compute_pass(enc_direct, json!(null)).unwrap();
        WgpuComputePassEncoder::push_debug_group(pass_direct, "g".into()).unwrap();
        encode(pass_direct, &words(&[op::POP_DEBUG_GROUP]), true).unwrap();
        registry::with_mut::<command_encoder::CommandEncoderEntry, _>(enc_direct, |e| {
            assert_eq!(e.invalid, None);
        })
        .unwrap();
        let enc_empty = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_empty = WgpuCommandEncoder::begin_compute_pass(enc_empty, json!(null)).unwrap();
        let direct_ops = [op::SET_PIPELINE, pipeline, op::DISPATCH, 1];
        encode(pass_empty, &words(&direct_ops), true).unwrap();
        registry::with_mut::<ComputePassEntry, _>(pass_empty, |p| {
            assert!(p.ended);
            assert_eq!(p.commands.capacity(), 0);
            assert_eq!(p.offsets.capacity(), 0);
        })
        .unwrap();
        registry::with_mut::<command_encoder::CommandEncoderEntry, _>(enc_empty, |e| {
            assert_eq!(e.invalid, None);
        })
        .unwrap();

        let enc_err = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_err = WgpuCommandEncoder::begin_compute_pass(enc_err, json!(null)).unwrap();
        let err_ops = [op::DISPATCH_INDIRECT, indirect_id, 2, 0];
        encode(pass_err, &words(&err_ops), true).unwrap();
        registry::with_mut::<command_encoder::CommandEncoderEntry, _>(enc_err, |e| {
            assert!(
                e.invalid
                    .as_deref()
                    .unwrap_or("")
                    .contains("dispatchWorkgroupsIndirect")
            );
        })
        .unwrap();

        let enc_bounds = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass_bounds = WgpuCommandEncoder::begin_compute_pass(enc_bounds, json!(null)).unwrap();
        assert_eq!(
            encode(pass_bounds, &[1, 2, 3], false).unwrap_err().name,
            crate::error::ErrorName::TypeError
        );
        let big_offset = (1u64 << 32) + 4;
        let bound_ops = [
            op::SET_BIND_GROUP,
            0,
            0,
            op::DISPATCH | flag::HAS_Y | flag::HAS_Z,
            u32::MAX,
            u32::MAX,
            u32::MAX,
            op::DISPATCH | flag::HAS_Z,
            2,
            u32::MAX,
            op::DISPATCH_INDIRECT,
            indirect_id,
            big_offset as u32,
            (big_offset >> 32) as u32,
        ];
        encode(pass_bounds, &words(&bound_ops), false).unwrap();
        registry::with_mut::<ComputePassEntry, _>(pass_bounds, |p| {
            assert_eq!(p.commands.len(), 3);
            assert!(matches!(
                p.commands[0],
                ComputeCommand::SetBindGroup(0, None, _)
            ));
            assert!(matches!(
                p.commands[1],
                ComputeCommand::Dispatch(u32::MAX, u32::MAX, u32::MAX)
            ));
            assert!(matches!(
                p.commands[2],
                ComputeCommand::Dispatch(2, 1, u32::MAX)
            ));
            assert!(
                p.error
                    .as_deref()
                    .unwrap_or("")
                    .contains(&big_offset.to_string())
            );
        })
        .unwrap();

        for id in [
            pass_bounds,
            enc_bounds,
            pass_err,
            enc_err,
            pass_empty,
            enc_empty,
            pass_direct,
            enc_direct,
            pass,
            encoder,
            group,
            pipeline,
            indirect_id,
            device_id,
        ] {
            registry::release(id);
        }
    }
}
