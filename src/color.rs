use wgpu::util::TextureBlitter;

const SHADER: &str = r#"
override P3: bool = false;
override LINEAR: bool = false;
override CLAMP: bool = true;
override PREMULTIPLIED: bool = false;

@group(0) @binding(0) var source: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn decode(c: vec3f) -> vec3f {
    let a = abs(c);
    return sign(c) * select(pow((a + 0.055) / 1.055, vec3f(2.4)), a / 12.92, a <= vec3f(0.04045));
}

fn encode(c: vec3f) -> vec3f {
    let a = abs(c);
    return sign(c) * select(1.055 * pow(a, vec3f(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3f(0.0031308));
}

@fragment
fn fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let texel = textureLoad(source, vec2i(position.xy), 0);
    let alpha = select(1.0, texel.a, PREMULTIPLIED);
    var color = texel.rgb / max(alpha, 1.0 / 65535.0);
    if CLAMP {
        color = clamp(color, vec3f(0.0), vec3f(1.0));
    }
    var light = decode(color);
    if P3 {
        light = mat3x3f(
            vec3f(1.2249401, -0.0420569, -0.0196376),
            vec3f(-0.2249404, 1.0420571, -0.0786361),
            vec3f(0.0, 0.0, 1.0982735),
        ) * light;
    }
    if !LINEAR {
        light = encode(clamp(light, vec3f(0.0), vec3f(1.0)));
    }
    return vec4f(light * alpha, texel.a);
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Convert {
    pub(crate) p3: bool,
    pub(crate) linear: bool,
    pub(crate) clamp: bool,
    pub(crate) premultiplied: bool,
}

pub(crate) fn converted(
    requested: wgpu::SurfaceColorSpace,
    format: wgpu::TextureFormat,
    target: wgpu::TextureFormat,
    premultiplied: bool,
    offered: impl Fn(wgpu::TextureFormat) -> wgpu::SurfaceColorSpaces,
) -> Option<(wgpu::TextureFormat, wgpu::SurfaceColorSpace, Convert)> {
    use wgpu::{SurfaceColorSpace as S, TextureFormat::Rgba16Float};

    let p3 = matches!(requested, S::DisplayP3 | S::ExtendedDisplayP3);
    let extended =
        format == Rgba16Float && matches!(requested, S::ExtendedSrgb | S::ExtendedDisplayP3);
    let needed = match (p3, extended) {
        (false, false) => return None,
        (true, false) => S::DisplayP3,
        (false, true) => S::ExtendedSrgb,
        (true, true) => S::ExtendedDisplayP3,
    };
    if needed
        .to_color_spaces()
        .is_some_and(|space| offered(target).contains(space))
    {
        return None;
    }
    let convert = |linear| Convert {
        p3,
        linear,
        clamp: !extended,
        premultiplied,
    };
    if offered(Rgba16Float).contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR) {
        return Some((Rgba16Float, S::ExtendedSrgbLinear, convert(true)));
    }
    p3.then(|| (target, S::Srgb, convert(false)))
}

pub(crate) struct Converter {
    pipeline: wgpu::RenderPipeline,
}

impl Converter {
    pub(crate) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        convert: Convert,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("canvas color"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let flag = |set: bool| f64::from(u8::from(set));
        let constants = [
            ("P3", flag(convert.p3)),
            ("LINEAR", flag(convert.linear)),
            ("CLAMP", flag(convert.clamp)),
            ("PREMULTIPLIED", flag(convert.premultiplied)),
        ];
        let options = wgpu::PipelineCompilationOptions {
            constants: &constants,
            ..Default::default()
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canvas color"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: options.clone(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: options,
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline }
    }

    pub(crate) fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("canvas color"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(source),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("canvas color"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

pub(crate) enum Show {
    Copy(TextureBlitter),
    Convert(Converter, wgpu::SurfaceColorSpace),
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use wgpu::{SurfaceColorSpace as S, SurfaceColorSpaces as C, TextureFormat as F};

    use super::*;

    fn windows(format: F) -> C {
        match format {
            F::Rgba16Float => C::EXTENDED_SRGB_LINEAR,
            _ => C::SRGB,
        }
    }

    #[test]
    fn only_a_color_space_the_surface_lacks_is_converted() {
        let plan = |requested, format| converted(requested, format, F::Bgra8Unorm, false, windows);
        assert_eq!(plan(S::Srgb, F::Bgra8Unorm), None);
        assert_eq!(plan(S::ExtendedSrgb, F::Bgra8Unorm), None);
        let (format, space, convert) = plan(S::DisplayP3, F::Bgra8Unorm).unwrap();
        assert_eq!((format, space), (F::Rgba16Float, S::ExtendedSrgbLinear));
        assert!(convert.p3 && convert.linear && convert.clamp);
        let (_, _, convert) = plan(S::ExtendedSrgb, F::Rgba16Float).unwrap();
        assert!(!convert.p3 && !convert.clamp);
        let srgb_only = |_| C::SRGB;
        let fallback = converted(S::DisplayP3, F::Bgra8Unorm, F::Bgra8Unorm, false, srgb_only);
        assert_eq!(
            fallback.map(|f| (f.0, f.1, f.2.linear)),
            Some((F::Bgra8Unorm, S::Srgb, false))
        );
        let native = |_| C::SRGB | C::DISPLAY_P3;
        assert_eq!(
            converted(S::DisplayP3, F::Bgra8Unorm, F::Bgra8Unorm, false, native),
            None
        );
        assert_eq!(
            converted(
                S::ExtendedSrgb,
                F::Rgba16Float,
                F::Bgra8Unorm,
                false,
                srgb_only
            ),
            None
        );
    }

    fn convert_texel(texel: [f64; 4], convert: Convert) -> Vec<f32> {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("a device");
        let make = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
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
                usage,
                view_formats: &[],
            })
        };
        let source = make(
            F::Rgba16Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let target = make(
            F::Rgba32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let source_view = source.create_view(&Default::default());
        let target_view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        let [r, g, b, a] = texel;
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &source_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        Converter::new(&device, F::Rgba32Float, convert).draw(
            &device,
            &mut encoder,
            &source_view,
            &target_view,
        );
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([encoder.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        readback
            .slice(..16)
            .get_mapped_range()
            .expect("a read mapping")
            .chunks(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }

    fn near(got: &[f32], want: [f32; 4]) {
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.005),
            "{got:?} is not {want:?}"
        );
    }

    #[test]
    fn display_p3_red_keeps_its_gamut_in_linear_light_and_clips_in_srgb() {
        let convert = |linear| Convert {
            p3: true,
            linear,
            clamp: true,
            premultiplied: false,
        };
        near(
            &convert_texel([1.0, 0.0, 0.0, 1.0], convert(true)),
            [1.2249, -0.0421, -0.0196, 1.0],
        );
        near(
            &convert_texel([1.0, 0.0, 0.0, 1.0], convert(false)),
            [1.0, 0.0, 0.0, 1.0],
        );
    }

    #[test]
    fn extended_values_survive_and_premultiplied_alpha_is_linearized_under_it() {
        let linear = Convert {
            p3: false,
            linear: true,
            clamp: false,
            premultiplied: true,
        };
        near(
            &convert_texel([1.0, 0.25, 0.0, 0.5], linear),
            [2.4773, 0.107, 0.0, 0.5],
        );
    }
}
