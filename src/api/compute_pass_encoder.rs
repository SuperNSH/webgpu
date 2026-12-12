use nsh_core::prelude::*;
use smallvec::SmallVec;

use crate::{
    api::{
        buffer::BufferEntry,
        command_encoder::{self, OwnedComputePass},
        compute_pipeline::ComputePipelineEntry,
        device::DeviceEntry,
        render_pass_encoder::{
            Command, Late, Made, Offsets, Recording, bind_group, decode_batch, immediates, record,
            record_batch, report_ended,
        },
    },
    bytes::{Batch, Bytes, DynamicOffsets, op, unknown_op},
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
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
        match command {
            ComputeCommand::SetPipeline(p) => pass.set_pipeline(p),
            ComputeCommand::SetBindGroup(i, g, o) => {
                pass.set_bind_group(*i, g.as_ref(), o.of(offsets))
            }
            ComputeCommand::Dispatch(x, y, z) => pass.dispatch_workgroups(*x, *y, *z),
            ComputeCommand::DispatchIndirect(b, o) => pass.dispatch_workgroups_indirect(b, *o),
            ComputeCommand::SetImmediates(o, d) => pass.set_immediates(*o, d),
            ComputeCommand::PushDebugGroup(l) => pass.push_debug_group(l),
            ComputeCommand::PopDebugGroup => pass.pop_debug_group(),
            ComputeCommand::InsertDebugMarker(l) => pass.insert_debug_marker(l),
        }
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
            target: self.target.take(),
        })
    }
}

struct EndedPass {
    encoder: Id,
    error: Option<String>,
    commands: Vec<ComputeCommand>,
    offsets: Vec<u32>,
    target: Option<OwnedComputePass>,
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
            if let Some(target) = &target {
                target.run(e, |p| replay(p, &commands, &offsets));
            }
        })
    }
}

fn set_pipeline(pipeline: u32) -> Result<Made<ComputeCommand>, NativeError> {
    registry::with(pipeline, |p: &ComputePipelineEntry| {
        Ok(ComputeCommand::SetPipeline(p.pipeline.clone()))
    })
}

fn set_bind_group(index: u32, group: Option<u32>) -> Result<Made<ComputeCommand>, NativeError> {
    Ok(bind_group(group)?.map(|g| ComputeCommand::SetBindGroup(index, g, Offsets::default())))
}

fn dispatch_indirect(buffer: u32, offset: f64) -> Result<Made<ComputeCommand>, NativeError> {
    let offset = command_encoder::enforce_u64("indirectOffset", offset)?;
    let buffer = registry::with(buffer, |b: &BufferEntry| b.buffer.clone())?;
    if !offset.is_multiple_of(4) || offset.checked_add(12).is_none_or(|e| e > buffer.size()) {
        return Ok(Err(format!(
            "indirectOffset {offset} must be a multiple of 4 with 12 bytes of arguments inside the buffer's {} bytes",
            buffer.size()
        )));
    }
    Ok(Ok(ComputeCommand::DispatchIndirect(buffer, offset)))
}

fn decode(
    batch: &mut Batch<'_>,
    offsets: &mut SmallVec<[u32; 8]>,
    _device: Id,
) -> Result<(&'static str, Made<ComputeCommand>), NativeError> {
    Ok(match batch.u32()? {
        op::SET_PIPELINE => ("setPipeline", set_pipeline(batch.u32()?)?),
        op::SET_BIND_GROUP => {
            let (index, group) = (batch.u32()?, batch.opt_u32()?);
            batch.offsets(offsets)?;
            ("setBindGroup", set_bind_group(index, group)?)
        }
        op::DISPATCH => {
            let x = batch.u32()?;
            let (y, z) = (batch.opt_u32()?, batch.opt_u32()?);
            let dispatch = ComputeCommand::Dispatch(x, y.unwrap_or(1), z.unwrap_or(1));
            ("dispatchWorkgroups", Ok(dispatch))
        }
        op::DISPATCH_INDIRECT => {
            let (buffer, offset) = (batch.u32()?, batch.f64()?);
            (
                "dispatchWorkgroupsIndirect",
                dispatch_indirect(buffer, offset)?,
            )
        }
        other => return Err(unknown_op(other)),
    })
}

fn encode(pass: Id, commands: &[u8], end: bool) -> Result<(), NativeError> {
    let device = registry::with(pass, |p: &ComputePassEntry| p.device)?;
    let (decoded, failed) = decode_batch(commands, device, decode);
    let mut late = Late::new();
    let ended = registry::with_mut::<ComputePassEntry, _>(pass, |p| {
        record_batch(p, decoded, &mut late);
        (end && failed.is_none()).then(|| p.end())
    })?;
    report_ended::<ComputePassEntry>(device, &late)?;
    if let Some(e) = failed {
        return Err(e);
    }
    match ended {
        None => Ok(()),
        Some(Ok(ended)) => ended.replay(),
        Some(Err(device)) => {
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
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("a device");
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
        let (indirect_id, _) = buffer(device, 0x100, &[2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0]);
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
        for indirect in [false, true] {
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
    #[test]
    fn a_batch_naming_its_own_pass_as_a_resource_is_a_type_error() {
        let (device_id, _device) = device();
        let encoder = WgpuCommandEncoder::create(device_id, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_compute_pass(encoder, json!(null)).unwrap();
        let id = f64::from(pass);
        let batches = [
            vec![f64::from(op::SET_PIPELINE), id],
            vec![f64::from(op::SET_BIND_GROUP), 0.0, id, 0.0],
            vec![f64::from(op::DISPATCH_INDIRECT), id, 0.0],
        ];
        for ops in batches {
            let bytes: Vec<u8> = ops.iter().flat_map(|v| v.to_ne_bytes()).collect();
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
}
