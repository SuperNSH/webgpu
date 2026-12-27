use std::{
    num::NonZeroU32,
    panic::{AssertUnwindSafe, catch_unwind},
};

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::{
        command_encoder::label,
        device::DeviceEntry,
        render_bundle::RenderBundleEntry,
        render_pass_encoder::{
            self, DrawCommand, DrawTarget, Made, Recording, immediates, record, span,
        },
    },
    bytes::{Bytes, DynamicOffsets},
    convert::{de, parse},
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderBundleEncoderDescriptor {
    #[serde(default)]
    label: String,
    #[serde(deserialize_with = "de::vec_opt")]
    color_formats: Vec<Option<wgpu::TextureFormat>>,
    #[serde(default, deserialize_with = "de::opt")]
    depth_stencil_format: Option<wgpu::TextureFormat>,
    #[serde(default = "one")]
    sample_count: u32,
    #[serde(default)]
    depth_read_only: bool,
    #[serde(default)]
    stencil_read_only: bool,
}

fn one() -> u32 {
    1
}

impl RenderBundleEncoderDescriptor {
    fn problem(&self) -> Option<String> {
        if self.color_formats.iter().all(Option::is_none) && self.depth_stencil_format.is_none() {
            return Some("colorFormats has no format and there is no depthStencilFormat".into());
        }
        if let Some(f) = self
            .color_formats
            .iter()
            .flatten()
            .find(|f| f.is_depth_stencil_format() || f.is_compressed())
        {
            return Some(format!("{f:?} is not a color-renderable format"));
        }
        if let Some(f) = self.depth_stencil_format
            && !f.is_depth_stencil_format()
        {
            return Some(format!("{f:?} is not a depth or stencil format"));
        }
        if !matches!(self.sample_count, 1 | 4) {
            return Some(format!("sampleCount {} is not 1 or 4", self.sample_count));
        }
        None
    }

    fn with<R>(&self, f: impl FnOnce(&wgpu::RenderBundleEncoderDescriptor<'_>) -> R) -> R {
        f(&wgpu::RenderBundleEncoderDescriptor {
            label: label(&self.label),
            color_formats: &self.color_formats,
            depth_stencil: self
                .depth_stencil_format
                .map(|format| wgpu::RenderBundleDepthStencil {
                    format,
                    depth_read_only: self.depth_read_only,
                    stencil_read_only: self.stencil_read_only,
                }),
            sample_count: self.sample_count,
            multiview: None::<NonZeroU32>,
        })
    }
}

pub struct RenderBundleEncoderEntry {
    pub device: Id,
    descriptor: RenderBundleEncoderDescriptor,
    commands: Vec<DrawCommand>,
    offsets: Vec<u32>,
    error: Option<String>,
    debug_depth: u32,
    finished: bool,
}

impl Recording for RenderBundleEncoderEntry {
    type Command = DrawCommand;
    const KIND: &'static str = "render bundle encoder";
    fn device(&self) -> Id {
        self.device
    }
    fn ended(&self) -> bool {
        self.finished
    }
    fn commands(&mut self) -> &mut Vec<DrawCommand> {
        &mut self.commands
    }
    fn offsets(&mut self) -> &mut Vec<u32> {
        &mut self.offsets
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
}

fn catch<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|panic| {
        panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "invalid render bundle".into())
    })
}

fn rec(
    encoder: u32,
    what: &str,
    make: impl FnOnce() -> Result<Made<DrawCommand>, NativeError>,
) -> Result<(), String> {
    guard(|| record::<RenderBundleEncoderEntry>(encoder, what, &[], make))
}

fn debug_group(encoder: u32, what: &str, open: bool) -> Result<(), NativeError> {
    let (device, finished) = registry::with_mut::<RenderBundleEncoderEntry, _>(encoder, |e| {
        if !e.finished {
            if open {
                e.debug_depth += 1;
            } else if let Some(depth) = e.debug_depth.checked_sub(1) {
                e.debug_depth = depth;
            } else {
                e.error
                    .get_or_insert_with(|| format!("{what}: no debug group is open"));
            }
        }
        (e.device, e.finished)
    })?;
    if finished {
        render_pass_encoder::report_ended::<RenderBundleEncoderEntry>(device, &[what])?;
    }
    Ok(())
}

#[module]
pub struct WgpuRenderBundleEncoder;

#[module]
impl WgpuRenderBundleEncoder {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: RenderBundleEncoderDescriptor =
                parse("GPURenderBundleEncoderDescriptor", descriptor)?;
            let error = desc.problem().or_else(|| {
                desc.with(|d| catch(|| drop(entry.device.create_render_bundle_encoder(d))))
                    .err()
            });
            if let Some(e) = &error {
                entry.report(
                    GpuErrorKind::Validation,
                    format!("createRenderBundleEncoder: {e}"),
                );
            }
            Ok(registry::insert(RenderBundleEncoderEntry {
                device,
                descriptor: desc,
                commands: Vec::new(),
                offsets: Vec::new(),
                error: error.map(|_| String::new()),
                debug_depth: 0,
                finished: false,
            }))
        })
    }

    pub fn set_pipeline(encoder: u32, pipeline: u32) -> Result<(), String> {
        rec(encoder, "setPipeline", || {
            render_pass_encoder::set_pipeline(pipeline)
        })
    }

    pub fn set_bind_group(
        encoder: u32,
        index: u32,
        bind_group: Option<u32>,
        dynamic_offsets: DynamicOffsets,
    ) -> Result<(), String> {
        guard(|| {
            record::<RenderBundleEncoderEntry>(encoder, "setBindGroup", &dynamic_offsets.0, || {
                render_pass_encoder::set_bind_group(index, bind_group)
            })
        })
    }

    pub fn set_vertex_buffer(
        encoder: u32,
        slot: u32,
        buffer: Option<u32>,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<(), String> {
        rec(encoder, "setVertexBuffer", || {
            render_pass_encoder::set_vertex_buffer(
                || registry::with_mut::<RenderBundleEncoderEntry, _>(encoder, |e| e.device),
                slot,
                buffer,
                offset.unwrap_or(0.0),
                size,
            )
        })
    }

    pub fn set_index_buffer(
        encoder: u32,
        buffer: u32,
        index_format: String,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<(), String> {
        rec(encoder, "setIndexBuffer", || {
            render_pass_encoder::set_index_buffer(
                buffer,
                render_pass_encoder::parse_index_format(&index_format)?,
                offset.unwrap_or(0.0),
                size,
            )
        })
    }

    pub fn draw(
        encoder: u32,
        vertex_count: u32,
        instance_count: Option<u32>,
        first_vertex: Option<u32>,
        first_instance: Option<u32>,
    ) -> Result<(), String> {
        rec(encoder, "draw", || {
            Ok(Ok(DrawCommand::Draw(
                span(first_vertex, vertex_count),
                span(first_instance, instance_count.unwrap_or(1)),
            )))
        })
    }

    pub fn draw_indexed(
        encoder: u32,
        index_count: u32,
        instance_count: Option<u32>,
        first_index: Option<u32>,
        base_vertex: Option<i32>,
        first_instance: Option<u32>,
    ) -> Result<(), String> {
        rec(encoder, "drawIndexed", || {
            Ok(Ok(DrawCommand::DrawIndexed(
                span(first_index, index_count),
                base_vertex.unwrap_or(0),
                span(first_instance, instance_count.unwrap_or(1)),
            )))
        })
    }

    pub fn draw_indirect(
        encoder: u32,
        indirect_buffer: u32,
        indirect_offset: f64,
    ) -> Result<(), String> {
        rec(encoder, "drawIndirect", || {
            render_pass_encoder::draw_indirect(false, indirect_buffer, indirect_offset)
        })
    }

    pub fn draw_indexed_indirect(
        encoder: u32,
        indirect_buffer: u32,
        indirect_offset: f64,
    ) -> Result<(), String> {
        rec(encoder, "drawIndexedIndirect", || {
            render_pass_encoder::draw_indirect(true, indirect_buffer, indirect_offset)
        })
    }

    pub fn set_immediates(encoder: u32, range_offset: u32, data: Bytes) -> Result<(), String> {
        rec(encoder, "setImmediates", || {
            Ok(immediates(range_offset, data).map(|(o, d)| DrawCommand::SetImmediates(o, d)))
        })
    }

    pub fn push_debug_group(encoder: u32) -> Result<(), String> {
        guard(|| debug_group(encoder, "pushDebugGroup", true))
    }

    pub fn pop_debug_group(encoder: u32) -> Result<(), String> {
        guard(|| debug_group(encoder, "popDebugGroup", false))
    }

    pub fn finish(encoder: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            #[derive(Deserialize, Default)]
            struct Desc {
                #[serde(default)]
                label: String,
            }
            let desc: Desc = parse("GPURenderBundleDescriptor", descriptor)?;
            finish(encoder, label(&desc.label))
        })
    }

    pub fn finish_plain(encoder: u32) -> Result<u32, String> {
        guard(|| finish(encoder, None))
    }
}

fn finish(encoder: u32, bundle_label: Option<&str>) -> Result<u32, NativeError> {
    let (device, finished, error, depth, (commands, offsets), bundle_desc) =
        registry::with_mut::<RenderBundleEncoderEntry, _>(encoder, |e| {
            let finished = e.finished;
            e.finished = true;
            (
                e.device,
                finished,
                e.error.take(),
                e.debug_depth,
                (
                    std::mem::take(&mut e.commands),
                    std::mem::take(&mut e.offsets),
                ),
                e.descriptor.clone(),
            )
        })?;
    let draws = commands.iter().filter(|c| c.is_draw()).count() as u64;
    let entry = DeviceEntry::get(device)?;
    let problem = if finished {
        Some("finish: the render bundle encoder is already finished".to_owned())
    } else {
        error
            .or_else(|| (depth > 0).then(|| "a debug group is still open".to_owned()))
            .map(|e| {
                if e.is_empty() {
                    e
                } else {
                    format!("finish: {e}")
                }
            })
    };
    let bundle = match problem {
        Some(problem) => {
            if !problem.is_empty() {
                entry.report(GpuErrorKind::Validation, problem);
            }
            None
        }
        None => {
            let made = bundle_desc.with(|d| {
                catch(|| {
                    let mut wgpu_encoder = entry.device.create_render_bundle_encoder(d);
                    for command in &commands {
                        wgpu_encoder.replay(command, &offsets);
                    }
                    wgpu_encoder.finish(&wgpu::RenderBundleDescriptor {
                        label: bundle_label,
                    })
                })
            });
            match made {
                Ok(bundle) => Some(bundle),
                Err(e) => {
                    entry.report(GpuErrorKind::Validation, format!("finish: {e}"));
                    None
                }
            }
        }
    };
    Ok(registry::insert(RenderBundleEntry {
        bundle,
        device,
        draws,
    }))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unbalanced_debug_groups_fail_finish() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let finish = |calls: &[bool]| {
            let encoder =
                WgpuRenderBundleEncoder::create(dev, json!({ "colorFormats": ["rgba8unorm"] }))
                    .unwrap();
            for open in calls {
                if *open {
                    WgpuRenderBundleEncoder::push_debug_group(encoder).unwrap();
                } else {
                    WgpuRenderBundleEncoder::pop_debug_group(encoder).unwrap();
                }
            }
            let bundle = WgpuRenderBundleEncoder::finish_plain(encoder).unwrap();
            registry::release(bundle);
            registry::release(encoder);
            DeviceEntry::get(dev)
                .unwrap()
                .errors
                .take_pending()
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
        };
        assert!(finish(&[true, false]).is_empty());
        assert_eq!(finish(&[true]), ["finish: a debug group is still open"]);
        assert_eq!(
            finish(&[false, true]),
            ["finish: popDebugGroup: no debug group is open"]
        );
        registry::release(dev);
    }

    #[test]
    fn finish_plain_creates_bundle_and_reports_already_finished() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let encoder =
            WgpuRenderBundleEncoder::create(dev, json!({ "colorFormats": ["rgba8unorm"] }))
                .unwrap();

        let first = WgpuRenderBundleEncoder::finish_plain(encoder).unwrap();
        let first_entry = registry::get::<RenderBundleEntry>(first).unwrap();
        assert!(first_entry.bundle.is_some());
        assert_eq!(first_entry.device, dev);
        assert!(
            DeviceEntry::get(dev)
                .unwrap()
                .errors
                .take_pending()
                .is_empty()
        );

        let second = WgpuRenderBundleEncoder::finish_plain(encoder).unwrap();
        let second_entry = registry::get::<RenderBundleEntry>(second).unwrap();
        assert!(second_entry.bundle.is_none());
        let errors = DeviceEntry::get(dev).unwrap().errors.take_pending();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, GpuErrorKind::Validation);
        assert!(errors[0].message.contains("already finished"));

        for id in [first, second, encoder, dev] {
            registry::release(id);
        }
    }
}
