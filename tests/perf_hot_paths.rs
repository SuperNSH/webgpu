#![cfg(not(target_arch = "wasm32"))]

use std::time::{Duration, Instant};

use nsh_webgpu::{
    api::{
        adapter::WgpuAdapter,
        bind_group::WgpuBindGroup,
        bind_group_layout::WgpuBindGroupLayout,
        canvas_context::WgpuCanvasContext,
        command_encoder::WgpuCommandEncoder,
        device::WgpuDevice,
        gpu::Wgpu,
        image_bitmap::WgpuImageBitmap,
        pipeline_layout::WgpuPipelineLayout,
        render_pass_encoder::WgpuRenderPassEncoder,
        render_pipeline::WgpuRenderPipeline,
        shader_module::WgpuShaderModule,
        texture::WgpuTexture,
        texture_view::WgpuTextureView,
    },
    bytes::Bytes,
    surface::offscreen,
};
use serde_json::json;

const OP_SET_PIPELINE: u32 = 0;
const OP_SET_BIND_GROUP: u32 = 1;
const OP_DRAW: u32 = 4;
const OP_SET_SCISSOR_RECT: u32 = 9;

const TEXTURE_USAGE_RENDER_ATTACHMENT: u32 = 0x10;
const TARGET_SIZE: u32 = 64;

const BATCH_GROUPS: usize = 25;
const COMMANDS_PER_BATCH: usize = BATCH_GROUPS * 4;
const BATCH_COUNT: usize = 100;
const BATCH_WARMUP: usize = 5;

const PASS_CYCLES: usize = 1_000;
const PASS_WARMUP: usize = 20;

const IMAGE_SIZE: u32 = 1_024;
const CROP_ITERS: usize = 30;
const CROP_WARMUP: usize = 5;

const CACHE_HIT_ITERS: usize = 10_000;
const CACHE_HIT_WARMUP: usize = 100;

const SHADER: &str = "
@vertex
fn vs() -> @builtin(position) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
";

fn percentiles_us(samples: &mut [Duration]) -> (f64, f64) {
    assert!(!samples.is_empty());
    samples.sort_unstable();
    let len = samples.len();
    let median = samples[len / 2];
    let p95_index = (len * 95).div_ceil(100).saturating_sub(1).min(len - 1);
    let p95 = samples[p95_index];
    (
        median.as_secs_f64() * 1_000_000.0,
        p95.as_secs_f64() * 1_000_000.0,
    )
}

fn report(name: &str, samples: &mut [Duration]) {
    let (median, p95) = percentiles_us(samples);
    let count = samples.len();
    println!("{name}: samples={count} median={median:.3}us p95={p95:.3}us");
}

fn push_word(bytes: &mut Vec<u8>, value: f64) {
    bytes.extend_from_slice(&value.to_ne_bytes());
}

fn build_render_pass_batch(pipeline: u32, bind_group: u32, groups: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(groups * 16 * size_of::<f64>());
    for _ in 0..groups {
        push_word(&mut bytes, f64::from(OP_SET_PIPELINE));
        push_word(&mut bytes, f64::from(pipeline));
        push_word(&mut bytes, f64::from(OP_SET_BIND_GROUP));
        push_word(&mut bytes, 0.0);
        push_word(&mut bytes, f64::from(bind_group));
        push_word(&mut bytes, 0.0);
        push_word(&mut bytes, f64::from(OP_SET_SCISSOR_RECT));
        push_word(&mut bytes, 0.0);
        push_word(&mut bytes, 0.0);
        push_word(&mut bytes, 4.0);
        push_word(&mut bytes, 4.0);
        push_word(&mut bytes, f64::from(OP_DRAW));
        push_word(&mut bytes, 3.0);
        push_word(&mut bytes, f64::NAN);
        push_word(&mut bytes, f64::NAN);
        push_word(&mut bytes, f64::NAN);
    }
    bytes
}

fn bench_render_pass_batch(device: u32, view: u32, pipeline: u32, bind_group: u32) {
    let batch = build_render_pass_batch(pipeline, bind_group, BATCH_GROUPS);
    let pass_desc = json!({
        "colorAttachments": [{
            "view": view,
            "loadOp": "clear",
            "storeOp": "store",
            "clearValue": [0.0, 0.0, 0.0, 1.0],
        }],
    });
    let encoder = WgpuCommandEncoder::create_labeled(device, None).expect("create encoder");
    WgpuDevice::push_error_scope(device, "validation".into()).expect("push error scope");

    for _ in 0..BATCH_WARMUP {
        let pass = WgpuCommandEncoder::begin_render_pass(encoder, pass_desc.clone())
            .expect("begin warmup render pass");
        WgpuRenderPassEncoder::encode_and_end(pass, Bytes(batch.clone()))
            .expect("encode warmup batch");
        Wgpu::release(pass).expect("release warmup pass");
    }

    let mut samples = Vec::with_capacity(BATCH_COUNT);
    for _ in 0..BATCH_COUNT {
        let pass = WgpuCommandEncoder::begin_render_pass(encoder, pass_desc.clone())
            .expect("begin render pass");
        let payload = Bytes(batch.clone());
        let start = Instant::now();
        WgpuRenderPassEncoder::encode_and_end(pass, payload).expect("encode and end batch");
        samples.push(start.elapsed());
        Wgpu::release(pass).expect("release pass");
    }

    let command_buffer = WgpuCommandEncoder::finish_plain(encoder).expect("finish encoder");
    let validation_error = WgpuDevice::pop_error_scope(device).expect("pop error scope");
    assert!(validation_error.is_null(), "{validation_error}");
    Wgpu::release(command_buffer).expect("release command buffer");
    Wgpu::release(encoder).expect("release encoder");

    let total = BATCH_COUNT * COMMANDS_PER_BATCH;
    let label =
        format!("render_pass_batch_decode_replay ({total} cmds = {BATCH_COUNT}x{COMMANDS_PER_BATCH})");
    report(&label, &mut samples);
}

fn bench_begin_end_render_pass(device: u32, view: u32) {
    let pass_desc = json!({
        "colorAttachments": [{
            "view": view,
            "loadOp": "clear",
            "storeOp": "store",
            "clearValue": [0.0, 0.0, 0.0, 1.0],
        }],
    });
    let encoder = WgpuCommandEncoder::create_labeled(device, None).expect("create encoder");
    WgpuDevice::push_error_scope(device, "validation".into()).expect("push error scope");

    for _ in 0..PASS_WARMUP {
        let desc = pass_desc.clone();
        let pass = WgpuCommandEncoder::begin_render_pass(encoder, desc)
            .expect("begin warmup render pass");
        WgpuRenderPassEncoder::end(pass).expect("end warmup render pass");
        Wgpu::release(pass).expect("release warmup pass");
    }

    let mut samples = Vec::with_capacity(PASS_CYCLES);
    for _ in 0..PASS_CYCLES {
        let desc = pass_desc.clone();
        let start = Instant::now();
        let pass = WgpuCommandEncoder::begin_render_pass(encoder, desc).expect("begin render pass");
        WgpuRenderPassEncoder::end(pass).expect("end render pass");
        samples.push(start.elapsed());
        Wgpu::release(pass).expect("release pass");
    }

    let command_buffer = WgpuCommandEncoder::finish_plain(encoder).expect("finish encoder");
    let validation_error = WgpuDevice::pop_error_scope(device).expect("pop error scope");
    assert!(validation_error.is_null(), "{validation_error}");
    Wgpu::release(command_buffer).expect("release command buffer");
    Wgpu::release(encoder).expect("release encoder");

    let label = format!("render_pass_begin_end_1_color ({PASS_CYCLES} cycles)");
    report(&label, &mut samples);
}

fn bench_image_bitmap_crop() {
    let source = vec![128u8; (IMAGE_SIZE * IMAGE_SIZE * 4) as usize];
    let options = json!({
        "crop": [128.0, 128.0, 512.0, 512.0],
        "premultiplyAlpha": "none",
    });

    for _ in 0..CROP_WARMUP {
        let created = WgpuImageBitmap::from_pixels(
            Bytes(source.clone()),
            IMAGE_SIZE,
            IMAGE_SIZE,
            options.clone(),
        )
        .expect("warmup crop");
        let id = u32::try_from(created["id"].as_u64().expect("bitmap id")).expect("u32 id");
        WgpuImageBitmap::close(id);
    }

    let mut samples = Vec::with_capacity(CROP_ITERS);
    for _ in 0..CROP_ITERS {
        let pixels = Bytes(source.clone());
        let opts = options.clone();
        let start = Instant::now();
        let created = WgpuImageBitmap::from_pixels(pixels, IMAGE_SIZE, IMAGE_SIZE, opts)
            .expect("crop bitmap");
        samples.push(start.elapsed());
        let id = u32::try_from(created["id"].as_u64().expect("bitmap id")).expect("u32 id");
        WgpuImageBitmap::close(id);
    }

    let label = format!("image_bitmap_from_pixels_crop_{IMAGE_SIZE}x{IMAGE_SIZE}");
    report(&label, &mut samples);
}

fn bench_offscreen_current_texture_cache_hit(device: u32) {
    let context = WgpuCanvasContext::allocate_context_id();
    offscreen::configure(
        context,
        json!({
            "device": device,
            "format": "rgba8unorm",
            "viewFormats": ["rgba8unorm-srgb"],
        }),
        TARGET_SIZE,
        TARGET_SIZE,
    )
    .expect("configure offscreen");
    let first = offscreen::current_texture(context).expect("first offscreen texture");

    for _ in 0..CACHE_HIT_WARMUP {
        let cached = offscreen::current_texture(context).expect("warmup cached texture");
        assert_eq!(cached, first);
    }

    let mut samples = Vec::with_capacity(CACHE_HIT_ITERS);
    for _ in 0..CACHE_HIT_ITERS {
        let start = Instant::now();
        let cached = offscreen::current_texture(context).expect("cached texture");
        samples.push(start.elapsed());
        assert_eq!(cached, first);
    }

    offscreen::unconfigure(context);
    Wgpu::release(first).expect("release offscreen texture");

    let label = format!("offscreen_current_texture_cache_hit ({CACHE_HIT_ITERS} calls)");
    report(&label, &mut samples);
}

#[test]
#[ignore]
fn hot_path_benchmarks() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .expect("tokio runtime");
    let adapter = runtime
        .block_on(Wgpu::request_adapter(json!({})))
        .expect("requestAdapter")
        .expect("an adapter");
    let device = runtime
        .block_on(WgpuAdapter::request_device(adapter, json!({})))
        .expect("requestDevice");

    let texture = WgpuTexture::create(
        device,
        json!({
            "size": [TARGET_SIZE, TARGET_SIZE],
            "format": "rgba8unorm",
            "usage": TEXTURE_USAGE_RENDER_ATTACHMENT,
        }),
    )
    .expect("create texture");
    let view = WgpuTextureView::create_default(texture).expect("create view");
    let shader =
        WgpuShaderModule::create(device, json!({ "code": SHADER })).expect("create shader");
    let bind_group_layout = WgpuBindGroupLayout::create(device, json!({ "entries": [] }))
        .expect("create bind group layout");
    let bind_group =
        WgpuBindGroup::create(device, json!({ "layout": bind_group_layout, "entries": [] }))
            .expect("create bind group");
    let pipeline_layout =
        WgpuPipelineLayout::create(device, json!({ "bindGroupLayouts": [bind_group_layout] }))
            .expect("create pipeline layout");
    let pipeline = WgpuRenderPipeline::create(
        device,
        json!({
            "layout": pipeline_layout,
            "vertex": {
                "module": shader,
                "entryPoint": "vs",
            },
            "fragment": {
                "module": shader,
                "entryPoint": "fs",
                "targets": [{ "format": "rgba8unorm" }],
            },
        }),
    )
    .expect("create render pipeline");

    bench_render_pass_batch(device, view, pipeline, bind_group);
    bench_begin_end_render_pass(device, view);
    bench_image_bitmap_crop();
    bench_offscreen_current_texture_cache_hit(device);

    for id in [
        pipeline,
        pipeline_layout,
        bind_group,
        bind_group_layout,
        shader,
        view,
        texture,
    ] {
        Wgpu::release(id).expect("release resource");
    }
    WgpuDevice::destroy(device).expect("destroy device");
    WgpuDevice::release(device).expect("release device");
    Wgpu::release(adapter).expect("release adapter");
}
