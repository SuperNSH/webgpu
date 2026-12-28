use std::ops::Range;

use wgpu::util::DeviceExt as _;

use crate::{
    api::device::DeviceEntry,
    error::{PipelineError, in_pipeline_scopes},
};

const EXTERNAL: &str = "texture_external";

pub(crate) fn has_external_textures(device: &wgpu::Device) -> bool {
    device.features().contains(wgpu::Features::EXTERNAL_TEXTURE)
}

fn words(code: &str) -> impl Iterator<Item = Range<usize>> {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(EXTERNAL).filter_map(move |(start, _)| {
        let end = start + EXTERNAL.len();
        let alone = !code[..start].chars().next_back().is_some_and(part)
            && !code[end..].chars().next().is_some_and(part);
        alone.then_some(start..end)
    })
}

fn loads(module: &naga::Module) -> Vec<Range<usize>> {
    let external = |ty: naga::Handle<naga::Type>| {
        matches!(
            module.types[ty].inner,
            naga::TypeInner::Image {
                class: naga::ImageClass::External,
                ..
            }
        )
    };
    let functions = module
        .functions
        .iter()
        .map(|(_, function)| function)
        .chain(module.entry_points.iter().map(|entry| &entry.function));
    let mut found = Vec::new();
    for function in functions {
        for (handle, expression) in function.expressions.iter() {
            let naga::Expression::ImageLoad { image, .. } = *expression else {
                continue;
            };
            let ty = match function.expressions[image] {
                naga::Expression::GlobalVariable(global) => module.global_variables[global].ty,
                naga::Expression::FunctionArgument(index) => function.arguments[index as usize].ty,
                _ => continue,
            };
            if external(ty)
                && let Some(span) = function.expressions.get_span(handle).to_range()
            {
                found.push(span);
            }
        }
    }
    found
}

fn without_comments(code: &str) -> Vec<u8> {
    let line_end = |byte: u8| matches!(byte, b'\n' | b'\r' | 0x0b | 0x0c);
    let mut out = code.as_bytes().to_vec();
    let (mut at, mut depth) = (0, 0usize);
    while at < out.len() {
        match (depth, out[at], out.get(at + 1)) {
            (_, b'/', Some(b'*')) => {
                depth += 1;
                out[at..at + 2].fill(b' ');
                at += 2;
            }
            (1.., b'*', Some(b'/')) => {
                depth -= 1;
                out[at..at + 2].fill(b' ');
                at += 2;
            }
            (0, b'/', Some(b'/')) => {
                while at < out.len() && !line_end(out[at]) {
                    out[at] = b' ';
                    at += 1;
                }
            }
            (0, ..) => at += 1,
            _ => {
                out[at] = b' ';
                at += 1;
            }
        }
    }
    out
}

fn closing_parenthesis(code: &[u8], from: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (at, byte) in code.iter().enumerate().skip(from) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn without_external_textures(code: &str) -> Option<String> {
    words(code).next()?;
    let module = naga::front::wgsl::parse_str(code).ok()?;
    let mut edits: Vec<(Range<usize>, &str)> =
        words(code).map(|word| (word, "texture_2d<f32>")).collect();
    let bare = without_comments(code);
    for name in loads(&module) {
        let close = closing_parenthesis(&bare, name.end)?;
        let level = if bare[..close].trim_ascii_end().ends_with(b",") {
            " 0"
        } else {
            ", 0"
        };
        edits.push((close..close, level));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut out = code.to_owned();
    for (range, text) in edits {
        out.replace_range(range, text);
    }
    Some(out)
}

const COPY: &str = r#"
struct Params {
    basis: vec4f,
    offset: vec2f,
    p3: u32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: Params;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn decode(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn encode(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

@fragment
fn fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = floor(position.xy);
    let texel_at = params.basis.xy * at.x + params.basis.zw * at.y + params.offset;
    var texel = textureLoad(source, vec2i(round(texel_at)), 0);
    if params.p3 != 0u {
        let light = mat3x3f(
            vec3f(0.8224621, 0.0331942, 0.0170827),
            vec3f(0.177538, 0.9668058, 0.0723974),
            vec3f(0.0, 0.0, 0.9105199),
        ) * decode(max(texel.rgb, vec3f(0.0)));
        texel = vec4f(encode(light), texel.a);
    }
    return texel;
}
"#;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn copy_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("external texture copy"),
        source: wgpu::ShaderSource::Wgsl(COPY.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("external texture copy"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn copy_pipeline_of(entry: &DeviceEntry) -> Result<wgpu::RenderPipeline, PipelineError> {
    if let Some(pipeline) = entry.external_copy.get() {
        return Ok(pipeline.clone());
    }
    let made = in_pipeline_scopes(&entry.device, || copy_pipeline(&entry.device))?;
    Ok(entry.external_copy.get_or_init(|| made).clone())
}

pub(crate) fn snapshot(
    entry: &DeviceEntry,
    pipeline: &wgpu::RenderPipeline,
    source: &wgpu::Texture,
    (width, height): (u32, u32),
    transform: [f32; 6],
    display_p3: bool,
) -> wgpu::Texture {
    let device = &entry.device;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("external texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut params = [0u32; 8];
    for (word, value) in params.iter_mut().zip(transform) {
        *word = value.to_bits();
    }
    params[6] = u32::from(display_p3);
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("external texture copy"),
        contents: bytemuck::cast_slice(&params),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("external texture copy"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &source.create_view(&Default::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.as_entire_binding(),
            },
        ],
    });
    let view = target.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("external texture copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    crate::instance::submit(&entry.queue, [encoder.finish()]);
    target
}

#[cfg(test)]
mod tests {
    use super::{COPY, copy_pipeline_of, without_external_textures};
    use crate::{api::device::DeviceEntry, registry};

    #[test]
    fn a_copy_pipeline_that_fails_is_not_kept() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_color_attachment_bytes_per_sample: 4,
                ..adapter.limits()
            },
            ..Default::default()
        }))
        .expect("a device");
        let id = DeviceEntry::register(device, queue, Some(adapter));
        let entry = DeviceEntry::get(id).unwrap();
        assert!(copy_pipeline_of(&entry).is_err());
        assert!(entry.external_copy.get().is_none());
        registry::release(id);
    }

    #[test]
    fn the_copy_shader_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(COPY)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(COPY)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("a valid copy shader");
    }

    #[test]
    fn external_textures_become_2d_textures_with_a_level() {
        let code = "@group(0) @binding(0) var t: texture_external;
@group(0) @binding(1) var s: sampler;
@group(0) @binding(2) var img: texture_storage_2d<rgba8unorm, read>;
fn pick(x: texture_external) -> vec4f { return textureLoad(x, vec2u(min(1u, 2u))); }
@fragment fn main() -> @location(0) vec4f {
  let my_texture_external = textureLoad(img, vec2u(0));
  return pick(t) + textureLoad(t, vec2i(0, 0), ) + textureSampleBaseClampToEdge(t, s, vec2f(0.5))
    + my_texture_external;
}";
        let out = without_external_textures(code).unwrap();
        assert!(out.contains("var t: texture_2d<f32>;"), "{out}");
        assert!(out.contains("fn pick(x: texture_2d<f32>)"), "{out}");
        assert!(
            out.contains("textureLoad(x, vec2u(min(1u, 2u)), 0)"),
            "{out}"
        );
        assert!(out.contains("textureLoad(t, vec2i(0, 0),  0)"), "{out}");
        let commented = "@group(0) @binding(0) var t: texture_external;
@fragment fn main() -> @location(0) vec4f {
  return textureLoad /* ) */ (
    t, // (
    vec2u(0), /* a /* nested ) */ one */
  ) + textureLoad(t, vec2u(1) // )
  );
}";
        let rewritten = without_external_textures(commented).unwrap();
        assert!(rewritten.contains("one */\n   0)"), "{rewritten}");
        assert!(rewritten.contains("// )\n  , 0)"), "{rewritten}");
        naga::front::wgsl::parse_str(&rewritten).expect("the commented shader still parses");
        assert!(
            out.contains("let my_texture_external = textureLoad(img, vec2u(0));"),
            "{out}"
        );
        naga::front::wgsl::parse_str(&out).expect("the rewritten shader still parses");
        assert_eq!(without_external_textures("fn f() {}"), None);
        assert_eq!(
            without_external_textures("var t: texture_external; nonsense"),
            None
        );
    }
}
