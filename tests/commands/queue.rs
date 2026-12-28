use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_webgpu::{
    api::{
        bind_group::WgpuBindGroup,
        buffer::{self, WgpuBuffer},
        command_encoder::WgpuCommandEncoder,
        compute_pass_encoder::WgpuComputePassEncoder as ComputePass,
        compute_pipeline::WgpuComputePipeline,
        device::WgpuDevice,
        gpu::Wgpu,
        queue::WgpuQueue,
        render_pass_encoder::WgpuRenderPassEncoder,
        shader_module::WgpuShaderModule,
        texture::WgpuTexture,
        texture_view::WgpuTextureView,
    },
    bytes::Bytes,
};
use serde_json::json;

use crate::common::*;

#[test]
fn array_buffer_round_trips_through_write_copy_and_map() {
    for wait_done in [true, false] {
        let device = device();
        let data = f32s(&[1.0, 2.0, 3.0, 4.0]);
        let source = WgpuBuffer::create(
            device,
            json!({ "size": 16, "usage": usage::COPY_SRC | usage::COPY_DST }),
        )
        .unwrap();
        let read = WgpuBuffer::create(
            device,
            json!({ "size": 16, "usage": usage::COPY_DST | usage::MAP_READ }),
        )
        .unwrap();
        WgpuQueue::write_buffer(device, source, 0.0, Bytes(data.clone())).unwrap();
        let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
        WgpuCommandEncoder::copy_buffer_to_buffer(encoder, source, 0.0, read, 0.0, Some(16.0))
            .unwrap();
        let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
        WgpuQueue::submit(device, vec![commands]).unwrap();
        if wait_done {
            wait(WgpuQueue::on_submitted_work_done(device).unwrap()).unwrap();
        }
        assert_eq!(read_buffer(read), data);
    }
}

#[test]
fn write_buffer_checks_its_range_on_the_device() {
    let device = device();
    let buffer = buffer_with(device, usage::COPY_SRC, &[0; 8]);
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    WgpuQueue::write_buffer(device, buffer, 4.0, Bytes(vec![0; 8])).unwrap();
    assert!(pop_error(device).unwrap().contains("inside 8 bytes"));
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    WgpuQueue::write_buffer(device, buffer, 2.0, Bytes(vec![0; 4])).unwrap();
    assert!(pop_error(device).is_some());
    let e = WgpuQueue::write_buffer(device, buffer, -4.0, Bytes(vec![0; 4])).unwrap_err();
    assert!(e.starts_with("TypeError:"), "{e}");
    let no_copy_dst =
        WgpuBuffer::create(device, json!({ "size": 8, "usage": usage::COPY_SRC })).unwrap();
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    WgpuQueue::write_buffer(device, no_copy_dst, 0.0, Bytes(vec![0; 4])).unwrap();
    assert!(pop_error(device).unwrap().contains("COPY_DST"));
}

#[test]
fn write_texture_respects_the_layout_offset() {
    let device = device();
    let mut data = Vec::new();
    for _ in 0..64 {
        data.extend([255, 0, 0, 255]);
    }
    for _ in 0..64 {
        data.extend([0, 255, 0, 255]);
    }
    let texture = WgpuTexture::create(
        device,
        json!({ "size": [64, 1], "format": "rgba8unorm", "usage": usage::T_COPY_SRC | usage::T_COPY_DST }),
    )
    .unwrap();
    WgpuQueue::write_texture(
        device,
        json!({ "texture": texture }),
        Bytes(data[256..].to_vec()),
        json!({ "bytesPerRow": 256 }),
        json!({ "width": 64, "height": 1 }),
    )
    .unwrap();
    assert_eq!(
        &read_texture(device, texture, 64, 1, 4)[..4],
        &[0, 255, 0, 255]
    );
    WgpuQueue::write_texture(
        device,
        json!({ "texture": texture }),
        Bytes(data.clone()),
        json!({ "offset": 256, "bytesPerRow": 256 }),
        json!([64, 1]),
    )
    .unwrap();
    assert_eq!(
        &read_texture(device, texture, 64, 1, 4)[..4],
        &[0, 255, 0, 255]
    );
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    WgpuQueue::write_texture(
        device,
        json!({ "texture": texture, "origin": [1, 0] }),
        Bytes(vec![9, 9, 9, 9, 8, 8, 8, 8]),
        json!({ "bytesPerRow": 8 }),
        json!([2, 1]),
    )
    .unwrap();
    assert_eq!(pop_error(device), None);
    assert_eq!(
        &read_texture(device, texture, 64, 1, 4)[4..12],
        &[9, 9, 9, 9, 8, 8, 8, 8]
    );
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    WgpuQueue::write_texture(
        device,
        json!({ "texture": texture }),
        Bytes(vec![0; 16]),
        json!({ "bytesPerRow": 256 }),
        json!([64, 1]),
    )
    .unwrap();
    assert!(pop_error(device).is_some());
}

#[test]
fn on_submitted_work_done_settles_after_the_work() {
    let device = device();
    let buffer = buffer_with(device, usage::COPY_SRC, &u32s(&[5, 6]));
    let ticket = WgpuQueue::on_submitted_work_done(device).unwrap();
    wait(ticket).unwrap();
    assert_eq!(read_back(device, buffer, 8), u32s(&[5, 6]));
}

const BUSY_WGSL: &str = "override iterations: u32;
@group(0) @binding(0) var<storage, read_write> data: array<u32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {
  var x = data[id.x] + id.x;
  for (var k = 0u; k < iterations; k++) {
    x = x * 1664525u + 1013904223u;
    x = x ^ (x >> 13u);
  }
  data[id.x] = x;
}";

struct Busy {
    device: u32,
    module: u32,
    data: u32,
}

impl Busy {
    const WORDS: u32 = 1 << 16;
    const MOST_ITERATIONS: u32 = 1 << 22;

    fn new(device: u32) -> Self {
        Self {
            device,
            module: WgpuShaderModule::create(device, json!({ "code": BUSY_WGSL })).unwrap(),
            data: WgpuBuffer::create(
                device,
                json!({ "size": Self::WORDS * 4, "usage": usage::STORAGE }),
            )
            .unwrap(),
        }
    }

    fn commands(&self, iterations: u32) -> u32 {
        let pipeline = WgpuComputePipeline::create(
            self.device,
            json!({ "layout": "auto", "compute": {
                "module": self.module,
                "constants": { "iterations": iterations },
            } }),
        )
        .unwrap();
        let layout = WgpuComputePipeline::get_bind_group_layout(pipeline, 0).unwrap();
        let group = WgpuBindGroup::create(
            self.device,
            json!({ "layout": layout, "entries": [
                { "binding": 0, "resource": { "buffer": self.data } },
            ] }),
        )
        .unwrap();
        let encoder = WgpuCommandEncoder::create(self.device, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_compute_pass(encoder, json!(null)).unwrap();
        ComputePass::set_pipeline(pass, pipeline).unwrap();
        ComputePass::set_bind_group(pass, 0, Some(group), Default::default()).unwrap();
        ComputePass::dispatch_workgroups(pass, Self::WORDS / 64, None, None).unwrap();
        ComputePass::end(pass).unwrap();
        WgpuCommandEncoder::finish(encoder, json!(null)).unwrap()
    }

    fn iterations_for(&self, busy: Duration) -> u32 {
        let takes = |iterations| {
            let commands = self.commands(iterations);
            let start = Instant::now();
            WgpuQueue::submit(self.device, vec![commands]).unwrap();
            wait(WgpuQueue::on_submitted_work_done(self.device).unwrap()).unwrap();
            start.elapsed()
        };
        let mut iterations = 64;
        // why: drivers may compile a pipeline on its first run, so one slow run proves nothing.
        while iterations < Self::MOST_ITERATIONS
            && (takes(iterations) < busy || takes(iterations) < busy)
        {
            iterations *= 2;
        }
        iterations
    }

    // why: Mesa's software Vulkan, with nothing polling it, blocks a later submit until a compute pass is done.
    fn driver_waits_in_submit(&self, iterations: u32) -> bool {
        let (_, queue) = buffer::wgpu_device(self.device).unwrap();
        let commands = self.commands(iterations);
        WgpuQueue::submit(self.device, vec![commands]).unwrap();
        let start = Instant::now();
        nsh_webgpu::instance::submit(&queue, []);
        nsh_webgpu::instance::submit(&queue, []);
        let waited = start.elapsed();
        wait(WgpuQueue::on_submitted_work_done(self.device).unwrap()).unwrap();
        waited > Duration::from_millis(50)
    }
}

struct Timings {
    busy: Duration,
    submit: Duration,
    mapped: Duration,
}

fn time_work_around(busy: &Busy, iterations: u32) -> Timings {
    let device = busy.device;
    let source = buffer_with(device, usage::COPY_SRC, &[7; 16]);
    let target = || {
        WgpuBuffer::create(
            device,
            json!({ "size": 16, "usage": usage::COPY_DST | usage::MAP_READ }),
        )
        .unwrap()
    };
    let copy_to = |target| {
        let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
        WgpuCommandEncoder::copy_buffer_to_buffer(encoder, source, 0.0, target, 0.0, Some(16.0))
            .unwrap();
        WgpuCommandEncoder::finish(encoder, json!(null)).unwrap()
    };
    let (early, late) = (target(), target());
    let (copy_early, copy_late) = (copy_to(early), copy_to(late));
    let long = busy.commands(iterations);

    WgpuQueue::submit(device, vec![copy_early]).unwrap();
    let start = Instant::now();
    WgpuQueue::submit(device, vec![long]).unwrap();
    let done = WgpuQueue::on_submitted_work_done(device).unwrap();
    let waiting = std::thread::spawn(move || {
        runtime().block_on(Wgpu::wait(done)).unwrap();
        start.elapsed()
    });
    std::thread::sleep(Duration::from_millis(10));
    let before = Instant::now();
    WgpuQueue::submit(device, vec![copy_late]).unwrap();
    let submit = before.elapsed();
    wait(WgpuBuffer::map_async(early, 1, None, None).unwrap()).unwrap();
    let mapped = start.elapsed();
    let took = waiting.join().unwrap();

    assert_eq!(
        WgpuBuffer::get_mapped_range(early, None, None).unwrap(),
        [7; 16]
    );
    assert_eq!(read_buffer(late), [7; 16]);
    Timings {
        busy: took,
        submit,
        mapped,
    }
}

#[test]
fn awaited_gpu_work_holds_up_no_submit_and_no_earlier_map() {
    const LONG: Duration = Duration::from_millis(50);
    let busy = Busy::new(device());
    let mut iterations = busy.iterations_for(Duration::from_millis(200));
    if busy.driver_waits_in_submit(iterations) {
        println!("skipped: this driver's own submit waits for the GPU");
        return;
    }
    let mut timings = time_work_around(&busy, iterations);
    // why: a loaded CI machine stalls for longer than the work runs, which calibrates it far too short.
    while timings.busy <= LONG && iterations < Busy::MOST_ITERATIONS {
        iterations *= 2;
        timings = time_work_around(&busy, iterations);
    }
    let Timings {
        busy,
        submit,
        mapped,
    } = timings;

    println!(
        "{iterations} iterations: busy {busy:?}, submit {submit:?}, the earlier copy mapped after {mapped:?}"
    );
    assert!(busy > LONG, "{busy:?}");
    assert!(submit < busy / 4, "{submit:?} of {busy:?}");
    assert!(mapped < busy, "{mapped:?} of {busy:?}");
}

#[test]
fn work_nobody_awaits_is_learned_of_without_another_call() {
    let device = device();
    let (_, queue) = buffer::wgpu_device(device).unwrap();
    let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
    let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
    WgpuQueue::submit(device, vec![commands]).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&done);
    queue.on_submitted_work_done(move || set.store(true, Ordering::Release));
    let start = Instant::now();
    while !done.load(Ordering::Acquire) {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn purging_keeps_what_is_alive() {
    let device = device();
    let alive = buffer_with(device, usage::COPY_SRC, &[9; 16]);
    for _ in 0..20 {
        let texture = WgpuTexture::create(
            device,
            json!({ "size": [256, 256], "format": "rgba8unorm", "usage": usage::T_RENDER_ATTACHMENT }),
        )
        .unwrap();
        let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
        let view = WgpuTextureView::create(texture, json!(null)).unwrap();
        let pass = WgpuCommandEncoder::begin_render_pass(
            encoder,
            json!({ "colorAttachments": [
                { "view": view, "clearValue": [1, 0, 0, 1], "loadOp": "clear", "storeOp": "store" },
            ] }),
        )
        .unwrap();
        WgpuRenderPassEncoder::end(pass).unwrap();
        let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
        WgpuQueue::submit(device, vec![commands]).unwrap();
        WgpuTexture::destroy(texture).unwrap();
        Wgpu::purge_gpu_resources();
    }
    assert_eq!(read_back(device, alive, 16), [9; 16]);
    WgpuDevice::destroy(device).unwrap();
    Wgpu::purge_gpu_resources();
}
