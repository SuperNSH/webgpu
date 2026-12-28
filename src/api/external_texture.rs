use nsh_core::{JsonValue, prelude::*};

use crate::{
    api::{command_encoder::label, device::DeviceEntry, texture::TextureEntry},
    convert::{Dict, FromJson, invalid, read},
    emulate,
    error::{NativeError, guard, in_pipeline_scopes},
    registry::{self, Id},
};

#[derive(Clone)]
pub enum ExternalSource {
    Native(wgpu::ExternalTexture),
    Copied(wgpu::Texture, wgpu::TextureView),
}

#[derive(Clone)]
pub struct ExternalTextureEntry {
    pub source: ExternalSource,
    pub device: Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pair {
    Seq(Option<u32>, Option<u32>),
    Extent { width: u32, height: u32 },
    Origin { x: u32, y: u32 },
}

impl FromJson<'_> for Pair {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match value {
            JsonValue::Array(seq) if seq.len() <= 2 => Ok(Self::Seq(
                seq.first().map(u32::from_json).transpose()?,
                seq.get(1).map(u32::from_json).transpose()?,
            )),
            JsonValue::Array(seq) => Err(format!(
                "a 2D origin or extent has at most 2 members, not {}",
                seq.len()
            )),
            JsonValue::Object(map) => {
                let d = Dict::from_json(value)?;
                if map.contains_key("width") {
                    Ok(Self::Extent {
                        width: d.req("width")?,
                        height: d.or("height", 1)?,
                    })
                } else {
                    Ok(Self::Origin {
                        x: d.or("x", 0)?,
                        y: d.or("y", 0)?,
                    })
                }
            }
            other => Err(invalid(other, "a 2D origin or extent")),
        }
    }
}

impl Pair {
    fn get(self, default_second: u32) -> (u32, u32) {
        match self {
            Pair::Seq(first, second) => (first.unwrap_or(0), second.unwrap_or(default_second)),
            Pair::Origin { x, y } => (x, y),
            Pair::Extent { width, height } => (width, height),
        }
    }
}

#[derive(Debug)]
struct Descriptor<'a> {
    label: &'a str,
    source: Id,
    color_space: Option<&'a str>,
    rotation: Option<f64>,
    mirrored: bool,
    crop_origin: Option<Pair>,
    crop_size: Option<Pair>,
}

impl<'a> FromJson<'a> for Descriptor<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            label: d.or("label", "")?,
            source: d.req("source")?,
            color_space: d.opt("colorSpace")?,
            rotation: d.opt("rotation")?,
            mirrored: d.or("mirrored", false)?,
            crop_origin: d.opt("cropOrigin")?,
            crop_size: d.opt("cropSize")?,
        })
    }
}

fn affine(f: impl Fn(f32, f32) -> (f32, f32)) -> [f32; 6] {
    let (tx, ty) = f(0.0, 0.0);
    let (ux, uy) = f(1.0, 0.0);
    let (vx, vy) = f(0.0, 1.0);
    [ux - tx, uy - ty, vx - tx, vy - ty, tx, ty]
}

const SRGB: wgpu::ExternalTextureTransferFunction = wgpu::ExternalTextureTransferFunction {
    a: 1.055,
    b: 0.003_130_8,
    g: 2.4,
    k: 12.92,
};

#[module]
pub struct WgpuExternalTexture;

#[module]
impl WgpuExternalTexture {
    pub fn import(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: Descriptor = read("GPUExternalTextureDescriptor", &descriptor)?;
            let texture = registry::with(desc.source, |t: &TextureEntry| t.texture.clone())?;
            let (tw, th) = (texture.width(), texture.height());
            let (ox, oy) = desc.crop_origin.map_or((0, 0), |p| p.get(0));
            let (cw, ch) = match desc.crop_size {
                Some(p) => p.get(1),
                None => (tw.saturating_sub(ox), th.saturating_sub(oy)),
            };
            let rotation = desc.rotation.unwrap_or(0.0);
            if ox > tw || oy > th || cw > tw - ox || ch > th - oy || cw == 0 || ch == 0 {
                return Err(NativeError::operation(format!(
                    "importExternalTexture: the crop ({ox}, {oy}) + {cw} x {ch} is outside the {tw} x {th} source or empty"
                )));
            }
            if !matches!(rotation as u32, 0 | 90 | 180 | 270) || rotation.fract() != 0.0 {
                return Err(NativeError::type_error(format!(
                    "rotation {rotation} is not 0, 90, 180 or 270"
                )));
            }
            let rotation = rotation as u32;
            let (w, h) = if rotation % 180 == 90 {
                (ch, cw)
            } else {
                (cw, ch)
            };
            let mirrored = desc.mirrored;
            let (ox, oy, cw_f, ch_f, tw_f, th_f) = (
                ox as f32, oy as f32, cw as f32, ch as f32, tw as f32, th as f32,
            );
            let to_plane = move |u: f32, v: f32| {
                let (s, t) = match rotation {
                    90 => (v, 1.0 - u),
                    180 => (1.0 - u, 1.0 - v),
                    270 => (1.0 - v, u),
                    _ => (u, v),
                };
                let s = if mirrored { 1.0 - s } else { s };
                ((ox + s * cw_f) / tw_f, (oy + t * ch_f) / th_f)
            };
            let sample_transform = affine(to_plane);
            let (wf, hf) = (w as f32, h as f32);
            let load_transform = affine(|x, y| {
                let (pu, pv) = to_plane((x + 0.5) / wf, (y + 0.5) / hf);
                (pu * tw_f - 0.5, pv * th_f - 0.5)
            });
            let p3 = match desc.color_space {
                None | Some("srgb") => false,
                Some("display-p3") => true,
                Some(other) => {
                    return Err(NativeError::type_error(format!(
                        "'{other}' is not a valid PredefinedColorSpace"
                    )));
                }
            };
            if !emulate::has_external_textures(&entry.device) {
                let copy = emulate::copy_pipeline_of(&entry)
                    .and_then(|pipeline| {
                        in_pipeline_scopes(&entry.device, || {
                            emulate::snapshot(
                                &entry,
                                &pipeline,
                                &texture,
                                (w, h),
                                load_transform,
                                p3,
                            )
                        })
                    })
                    .map_err(|e| {
                        NativeError::operation(format!("importExternalTexture: {}", e.message))
                    })?;
                let view = copy.create_view(&wgpu::TextureViewDescriptor::default());
                return Ok(registry::insert(ExternalTextureEntry {
                    source: ExternalSource::Copied(copy, view),
                    device,
                }));
            }
            let (gamut, src_tf, dst_tf) = if p3 {
                (
                    [
                        0.822_462_1,
                        0.033_194_2,
                        0.017_082_7,
                        0.177_538,
                        0.966_805_8,
                        0.072_397_4,
                        0.0,
                        0.0,
                        0.910_519_9,
                    ],
                    SRGB,
                    SRGB,
                )
            } else {
                (
                    [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                    wgpu::ExternalTextureTransferFunction::default(),
                    wgpu::ExternalTextureTransferFunction::default(),
                )
            };
            let plane = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let external_texture = entry.device.create_external_texture(
                &wgpu::ExternalTextureDescriptor {
                    label: label(desc.label),
                    width: w,
                    height: h,
                    format: wgpu::ExternalTextureFormat::Rgba,
                    yuv_conversion_matrix: [
                        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
                        1.0,
                    ],
                    gamut_conversion_matrix: gamut,
                    src_transfer_function: src_tf,
                    dst_transfer_function: dst_tf,
                    sample_transform,
                    load_transform,
                },
                &[&plane],
            );
            Ok(registry::insert(ExternalTextureEntry {
                source: ExternalSource::Native(external_texture),
                device,
            }))
        })
    }

    pub fn destroy(external_texture: u32) -> Result<(), String> {
        guard(|| {
            let entry = registry::get::<ExternalTextureEntry>(external_texture)?;
            match entry.source {
                ExternalSource::Native(external) => external.destroy(),
                ExternalSource::Copied(texture, _) => texture.destroy(),
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn device(native: bool) -> Option<(Id, wgpu::Device, wgpu::Queue)> {
        let adapter = crate::instance::request_adapter(&Default::default())?;
        let features = if native {
            wgpu::Features::EXTERNAL_TEXTURE
        } else {
            wgpu::Features::empty()
        };
        if !adapter.features().contains(features) {
            return None;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            required_limits: crate::instance::default_limits(&adapter),
            ..Default::default()
        }))
        .ok()?;
        Some((
            DeviceEntry::register(device.clone(), queue.clone(), None),
            device,
            queue,
        ))
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    type Loaded = ((u32, u32), Vec<[u8; 4]>);

    fn load_on(native: bool, desc: serde_json::Value) -> Option<Loaded> {
        let (id, device, queue) = device(native)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &[RED, GREEN, BLUE, WHITE].concat(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: None,
            },
            texture.size(),
        );
        let source = registry::insert(TextureEntry {
            texture,
            device: id,
            frame_of: None,
            tracked: None,
        });
        let mut desc = desc;
        desc["source"] = json!(source);
        let external = WgpuExternalTexture::import(id, desc).unwrap();
        let external = registry::get::<ExternalTextureEntry>(external)
            .unwrap()
            .source;
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4 * 16 + 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: out.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let code = "@group(0) @binding(0) var t: texture_external;
                 @group(0) @binding(1) var<storage, read_write> o: array<vec4u, 5>;
                 @compute @workgroup_size(1) fn main() {
                   let d = textureDimensions(t);
                   o[4] = vec4u(d, 0, 0);
                   for (var y = 0u; y < d.y; y++) {
                     for (var x = 0u; x < d.x; x++) {
                       o[y * d.x + x] = vec4u(round(textureLoad(t, vec2u(x, y)) * 255.0));
                     }
                   }
                 }";
        let code = match &external {
            ExternalSource::Native(_) => code.to_owned(),
            ExternalSource::Copied(..) => emulate::without_external_textures(code).unwrap(),
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(code.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: match &external {
                        ExternalSource::Native(external) => {
                            wgpu::BindingResource::ExternalTexture(external)
                        }
                        ExternalSource::Copied(_, view) => wgpu::BindingResource::TextureView(view),
                    },
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, None);
        crate::instance::submit(&queue, [encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let words: Vec<u32> = read
            .slice(..)
            .get_mapped_range()
            .expect("a read mapping")
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let size = (words[16], words[17]);
        let texels = (0..(size.0 * size.1) as usize)
            .map(|i| [0, 1, 2, 3].map(|c| words[i * 4 + c] as u8))
            .collect();
        Some((size, texels))
    }

    #[test]
    fn pair_reads_sequences_extents_and_origins_and_rejects_bad_inputs() {
        let pair = |v: JsonValue| read::<Pair>("pair", &v);
        assert_eq!(pair(json!([])).unwrap().get(0), (0, 0));
        assert_eq!(pair(json!([])).unwrap().get(1), (0, 1));
        assert_eq!(pair(json!([3])).unwrap().get(0), (3, 0));
        assert_eq!(pair(json!([3])).unwrap().get(1), (3, 1));
        assert_eq!(pair(json!([3, 4])).unwrap().get(0), (3, 4));
        assert_eq!(pair(json!([3, 4])).unwrap().get(1), (3, 4));
        assert_eq!(
            pair(json!({ "width": 8, "height": 6 })).unwrap().get(0),
            (8, 6)
        );
        assert_eq!(pair(json!({ "width": 8 })).unwrap().get(0), (8, 1));
        assert_eq!(pair(json!({ "x": 2, "y": 5 })).unwrap().get(1), (2, 5));
        assert_eq!(pair(json!({ "x": 2 })).unwrap().get(1), (2, 0));
        assert_eq!(pair(json!({ "y": 5 })).unwrap().get(1), (0, 5));
        assert_eq!(pair(json!({})).unwrap().get(1), (0, 0));
        let too_long = pair(json!([1, 2, 3])).unwrap_err().to_string();
        assert!(too_long.starts_with("TypeError:"), "{too_long}");
        assert!(too_long.contains("at most 2 members, not 3"), "{too_long}");
        for bad in [
            json!([-1, 0]),
            json!(["1"]),
            json!([1.5]),
            json!({ "width": "bad" }),
            json!({ "width": 2, "height": -1 }),
            json!({ "x": "bad" }),
            json!({ "y": 1.5 }),
            json!(42),
            json!("text"),
            json!(true),
            json!(null),
        ] {
            let err = pair(bad.clone()).unwrap_err().to_string();
            assert!(err.starts_with("TypeError:"), "{bad}: {err}");
        }
        let value = json!({
            "source": 7,
            "colorSpace": null,
            "rotation": null,
            "cropOrigin": null,
            "cropSize": null,
        });
        let desc: Descriptor = read("GPUExternalTextureDescriptor", &value).unwrap();
        assert_eq!(desc.source, 7);
        assert_eq!(desc.label, "");
        assert_eq!(desc.color_space, None);
        assert_eq!(desc.rotation, None);
        assert!(!desc.mirrored);
        assert_eq!(desc.crop_origin, None);
        assert_eq!(desc.crop_size, None);
    }

    fn crop_mirror_and_rotation(native: bool) {
        let load = |desc| load_on(native, desc);
        let Some(identity) = load(json!({})) else {
            eprintln!("no EXTERNAL_TEXTURE on this adapter: skipped");
            return;
        };
        assert_eq!(identity, ((2, 2), vec![RED, GREEN, BLUE, WHITE]));
        assert_eq!(
            load(json!({ "mirrored": true })).unwrap(),
            ((2, 2), vec![GREEN, RED, WHITE, BLUE])
        );
        assert_eq!(
            load(json!({ "rotation": 90 })).unwrap(),
            ((2, 2), vec![BLUE, RED, WHITE, GREEN])
        );
        assert_eq!(
            load(json!({ "rotation": 180 })).unwrap(),
            ((2, 2), vec![WHITE, BLUE, GREEN, RED])
        );
        assert_eq!(
            load(json!({ "cropOrigin": [1, 0], "cropSize": [1, 2] })).unwrap(),
            ((1, 2), vec![GREEN, WHITE])
        );
        assert_eq!(
            load(json!({ "cropOrigin": { "x": 0, "y": 1 }, "cropSize": { "width": 2, "height": 1 }, "rotation": 90 }))
                .unwrap(),
            ((1, 2), vec![BLUE, WHITE])
        );
    }

    #[test]
    fn crop_mirror_and_rotation_reach_the_shader() {
        crop_mirror_and_rotation(true);
    }

    #[test]
    fn a_device_without_external_textures_reads_a_copy_with_the_same_transforms() {
        crop_mirror_and_rotation(false);
    }
}
