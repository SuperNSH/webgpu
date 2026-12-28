use std::sync::OnceLock;

use nsh_webgpu::api::{
    adapter::WgpuAdapter,
    buffer::WgpuBuffer,
    canvas_context::{self, WgpuCanvasContext},
    command_encoder::WgpuCommandEncoder,
    gpu::Wgpu,
    queue::WgpuQueue,
    render_pass_encoder::WgpuRenderPassEncoder,
    texture_view::WgpuTextureView,
};
use serde_json::{Value, json};

fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a runtime")
    })
}

fn device() -> u32 {
    let adapter = runtime()
        .block_on(Wgpu::request_adapter(json!({})))
        .expect("requestAdapter")
        .expect("an adapter on this machine");
    runtime()
        .block_on(WgpuAdapter::request_device(adapter, json!({})))
        .expect("requestDevice")
}

const USAGE: u32 = 0x10 | 0x01;

fn configuration(device: u32, extra: Value, width: u32, height: u32) -> Value {
    let mut c = json!({
        "device": device,
        "format": Wgpu::preferred_canvas_format(),
        "usage": USAGE,
        "alphaMode": "premultiplied",
        "width": width,
        "height": height,
    });
    if let (Some(c), Some(extra)) = (c.as_object_mut(), extra.as_object()) {
        c.extend(extra.clone());
    }
    c
}

fn clear_and_read(
    device: u32,
    texture: u32,
    width: u32,
    color: [f64; 4],
    x: u32,
    y: u32,
) -> [u8; 4] {
    let view = WgpuTextureView::create(texture, json!(null)).unwrap();
    let encoder = WgpuCommandEncoder::create(device, json!(null)).unwrap();
    let pass = WgpuCommandEncoder::begin_render_pass(
        encoder,
        json!({ "colorAttachments": [{ "view": view, "clearValue": color, "loadOp": "clear", "storeOp": "store" }] }),
    )
    .unwrap();
    WgpuRenderPassEncoder::end(pass).unwrap();
    let bytes_per_row = (width * 4).div_ceil(256) * 256;
    let height = y + 1;
    let readback = WgpuBuffer::create(
        device,
        json!({ "size": bytes_per_row * height, "usage": 0x08 | 0x01 }),
    )
    .unwrap();
    WgpuCommandEncoder::copy_texture_to_buffer(
        encoder,
        json!({ "texture": texture }),
        json!({ "buffer": readback, "bytesPerRow": bytes_per_row }),
        json!([width, height]),
    )
    .unwrap();
    let commands = WgpuCommandEncoder::finish(encoder, json!(null)).unwrap();
    WgpuQueue::submit(device, vec![commands]).unwrap();
    let ticket = WgpuBuffer::map_async(readback, 1, None, None).unwrap();
    runtime().block_on(Wgpu::wait(ticket)).unwrap();
    let bytes = WgpuBuffer::get_mapped_range(readback, None, None).unwrap();
    WgpuBuffer::unmap(readback).unwrap();
    let i = (y * bytes_per_row + x * 4) as usize;
    let p = &bytes[i..i + 4];
    if Wgpu::preferred_canvas_format().starts_with("bgra") {
        [p[2], p[1], p[0], p[3]]
    } else {
        [p[0], p[1], p[2], p[3]]
    }
}

fn error_name(result: Result<impl std::fmt::Debug, String>) -> String {
    let error = result.expect_err("an error");
    error.split(':').next().unwrap_or_default().to_owned()
}

#[test]
fn context_ids_are_unique_and_destroy_drops_the_context() {
    let _alone = alone();
    let a = WgpuCanvasContext::allocate_context_id();
    let b = WgpuCanvasContext::allocate_context_id();
    assert_ne!(a, b);
    WgpuCanvasContext::make(a).unwrap();
    let before = canvas_context::context_count();
    WgpuCanvasContext::destroy_context(a);
    assert_eq!(canvas_context::context_count(), before);
    WgpuCanvasContext::release(a);
    assert_eq!(canvas_context::context_count(), before - 1);
    let c = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(c).unwrap();
    WgpuCanvasContext::release(c);
    let before = canvas_context::context_count();
    WgpuCanvasContext::destroy_context(c);
    assert_eq!(canvas_context::context_count(), before - 1);
    let before = canvas_context::context_count();
    assert_eq!(error_name(WgpuCanvasContext::make(c)), "InvalidStateError");
    assert_eq!(canvas_context::context_count(), before);
    let d = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::destroy_context(d);
    assert_eq!(error_name(WgpuCanvasContext::make(d)), "InvalidStateError");
    assert_eq!(canvas_context::context_count(), before);
    assert_eq!(
        WgpuCanvasContext::native_surface(b),
        json!({ "surface": "0", "width": 0.0, "height": 0.0, "scale": 0.0 })
    );
}

#[test]
fn configure_rejects_what_the_spec_rejects() {
    let _alone = alone();
    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    let bad = |extra: Value| WgpuCanvasContext::configure(id, configuration(device, extra, 8, 8));
    let color_space = bad(json!({ "colorSpace": "rec2020" })).unwrap_err();
    assert!(color_space.starts_with("TypeError") && color_space.contains("PredefinedColorSpace"));
    let tone = bad(json!({ "toneMapping": { "mode": "loud" } })).unwrap_err();
    assert!(tone.starts_with("TypeError") && tone.contains("GPUCanvasToneMappingMode"));
    assert_eq!(
        error_name(bad(json!({ "alphaMode": "weird" }))),
        "TypeError"
    );
    assert_eq!(error_name(bad(json!({ "format": "r8unorm" }))), "TypeError");
    assert_eq!(error_name(bad(json!({ "device": 999_999 }))), "TypeError");
    for ok in [
        json!({ "colorSpace": "display-p3" }),
        json!({ "toneMapping": { "mode": "extended" }, "format": "rgba16float" }),
        json!({ "alphaMode": "opaque" }),
    ] {
        bad(ok).unwrap();
    }
    WgpuCanvasContext::destroy_context(id);
}

#[test]
fn frames_offscreen_until_a_view_attaches() {
    let _alone = alone();
    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    assert_eq!(
        error_name(WgpuCanvasContext::get_current_texture(id, 16, 16)),
        "InvalidStateError"
    );
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 16, 16)).unwrap();
    assert!(!WgpuCanvasContext::has_surface(id));
    let first = WgpuCanvasContext::get_current_texture(id, 16, 16).unwrap();
    assert_eq!(
        WgpuCanvasContext::get_current_texture(id, 16, 16).unwrap(),
        first,
        "one texture per frame"
    );
    assert_eq!(
        clear_and_read(device, first, 16, [0.0, 1.0, 0.0, 1.0], 3, 3),
        [0, 255, 0, 255]
    );
    WgpuCanvasContext::present(id).unwrap();
    let second = WgpuCanvasContext::get_current_texture(id, 16, 16).unwrap();
    assert_ne!(second, first, "a new texture after present");
    let resized = WgpuCanvasContext::get_current_texture(id, 32, 16).unwrap();
    assert_ne!(resized, second, "a new texture after a resize");
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 32, 16)).unwrap();
    let reconfigured = WgpuCanvasContext::get_current_texture(id, 32, 16).unwrap();
    assert_ne!(reconfigured, resized, "a new texture after configure");
    WgpuCanvasContext::unconfigure(id).unwrap();
    assert_eq!(
        error_name(WgpuCanvasContext::get_current_texture(id, 32, 16)),
        "InvalidStateError"
    );
    WgpuCanvasContext::destroy_context(id);
}

#[cfg(target_os = "macos")]
#[test]
fn frames_come_from_an_attached_metal_layer() {
    let _alone = alone();
    use nsh_webgpu::surface::views;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::CAMetalLayer;

    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let offscreen = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    clear_and_read(device, offscreen, 64, [0.0, 0.0, 1.0, 1.0], 0, 0);
    WgpuCanvasContext::present(id).unwrap();

    let layer = CAMetalLayer::new();
    layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(32.0, 32.0)));
    layer.setContentsScale(2.0);
    let pointer = std::ptr::from_ref(&*layer) as *mut std::ffi::c_void;
    // SAFETY: the layer lives until the end of the test, after the surface.
    let surface = unsafe {
        nsh_webgpu::instance::instance()
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(pointer))
    }
    .expect("a surface for the layer");
    views::attach(id, surface, 64, 64);
    canvas_context::set_native(id, pointer as usize, 32.0, 32.0, 2.0);
    canvas_context::surface_attached(id);
    assert!(WgpuCanvasContext::has_surface(id));
    assert_eq!(
        layer.drawableSize(),
        CGSize::new(64.0, 64.0),
        "configured at the canvas size"
    );
    let native = WgpuCanvasContext::native_surface(id);
    assert_eq!(native["surface"], json!((pointer as usize).to_string()));
    assert_eq!(native["width"], json!(32.0));

    let drawn = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    assert_ne!(drawn, offscreen);
    assert_eq!(
        clear_and_read(device, drawn, 64, [1.0, 0.0, 0.0, 1.0], 10, 10),
        [255, 0, 0, 255]
    );
    WgpuCanvasContext::present(id).unwrap();
    WgpuCanvasContext::get_current_texture(id, 48, 40).unwrap();
    assert_eq!(layer.drawableSize(), CGSize::new(48.0, 40.0));
    WgpuCanvasContext::present(id).unwrap();

    let before = canvas_context::context_count();
    WgpuCanvasContext::destroy_context(id);
    assert_eq!(
        canvas_context::context_count(),
        before,
        "kept while the view is there"
    );
    canvas_context::view_gone(id);
    assert!(!WgpuCanvasContext::has_surface(id));
    assert_eq!(
        canvas_context::context_count(),
        before,
        "kept while a context object holds it"
    );
    WgpuCanvasContext::release(id);
    assert_eq!(canvas_context::context_count(), before - 1);
}

#[cfg(target_os = "macos")]
fn attach_layer(id: u32) -> objc2::rc::Retained<objc2_quartz_core::CAMetalLayer> {
    use nsh_webgpu::surface::views;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::CAMetalLayer;

    let layer = CAMetalLayer::new();
    layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(32.0, 32.0)));
    layer.setContentsScale(2.0);
    let pointer = std::ptr::from_ref(&*layer) as *mut std::ffi::c_void;
    // SAFETY: the layer is returned to the test, which keeps it past the
    let surface = unsafe {
        nsh_webgpu::instance::instance()
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(pointer))
    }
    .expect("a surface for the layer");
    views::attach(id, surface, 64, 64);
    canvas_context::set_native(id, pointer as usize, 32.0, 32.0, 2.0);
    canvas_context::surface_attached(id);
    layer
}

#[cfg(target_os = "macos")]
#[test]
fn a_past_frame_expires_when_the_canvas_is_reconfigured() {
    let _alone = alone();
    use nsh_webgpu::api::{
        texture::TextureEntry,
        texture_view::{TextureViewEntry, WgpuTextureView},
    };

    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let _layer = attach_layer(id);
    let size = |view: u32| {
        let entry = TextureViewEntry::lookup(view).expect("the view stays");
        entry.view.texture().size().width
    };
    let texture = |id: u32| TextureEntry::lookup(id).expect("the texture stays").texture;
    let frame = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    let drawable = texture(frame);
    let held = WgpuTextureView::create(frame, json!({})).unwrap();
    WgpuCanvasContext::present(id).unwrap();
    WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    assert_eq!(size(held), 64);
    assert_eq!(texture(frame), drawable);
    WgpuCanvasContext::present(id).unwrap();
    let resized = WgpuCanvasContext::get_current_texture(id, 48, 40).unwrap();
    assert_eq!(
        size(held),
        1,
        "the past frame's view still holds its buffer"
    );
    assert_ne!(
        texture(frame),
        drawable,
        "the past frame's texture still holds its buffer"
    );
    assert_eq!(
        texture(frame).size(),
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        }
    );
    let current = WgpuTextureView::create(resized, json!({})).unwrap();
    assert_eq!(size(current), 48);
    WgpuCanvasContext::present(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 48, 40)).unwrap();
    assert_eq!(size(current), 1);
    WgpuCanvasContext::destroy_context(id);
    canvas_context::view_gone(id);
    WgpuCanvasContext::release(id);
}

#[cfg(target_os = "macos")]
#[test]
fn a_view_going_with_an_unpresented_frame_does_not_panic() {
    let _alone = alone();
    let device = device();
    for unmount_first in [true, false] {
        let id = WgpuCanvasContext::allocate_context_id();
        WgpuCanvasContext::make(id).unwrap();
        WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
        let layer = attach_layer(id);
        let acquired = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
        clear_and_read(device, acquired, 64, [1.0, 0.0, 0.0, 1.0], 1, 1);
        if unmount_first {
            WgpuCanvasContext::destroy_context(id);
        }
        let panics = canvas_context::teardown_panics();
        let teardown = std::panic::catch_unwind(|| canvas_context::view_gone(id));
        assert!(teardown.is_ok(), "view_gone let a panic out");
        assert_eq!(
            canvas_context::teardown_panics(),
            panics,
            "the view's teardown panicked (caught)"
        );
        if !unmount_first {
            WgpuCanvasContext::destroy_context(id);
        }
        assert!(!WgpuCanvasContext::has_surface(id));
        let offscreen = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
        assert_ne!(offscreen, acquired);
        assert_eq!(
            clear_and_read(device, offscreen, 64, [0.0, 1.0, 0.0, 1.0], 2, 2),
            [0, 255, 0, 255]
        );
        WgpuCanvasContext::present(id).unwrap();
        let before = canvas_context::context_count();
        WgpuCanvasContext::release(id);
        assert_eq!(canvas_context::context_count(), before - 1);
        drop(layer);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_frame_in_flight_outlives_its_view() {
    let _alone = alone();
    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let layer = attach_layer(id);
    let frame = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    canvas_context::view_gone(id);
    assert_eq!(
        clear_and_read(device, frame, 64, [1.0, 0.0, 0.0, 1.0], 1, 1),
        [255, 0, 0, 255]
    );
    WgpuCanvasContext::present(id).unwrap();
    let next = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    assert_ne!(next, frame);
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
    drop(layer);
}

#[cfg(target_os = "macos")]
#[test]
fn a_view_attaches_as_frames_are_drawn() {
    use nsh_webgpu::{api::device::WgpuDevice, surface::views};

    let _alone = alone();
    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let draw = || {
        let frame = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
        WgpuTextureView::create(frame, json!(null)).unwrap();
        WgpuCanvasContext::present(id).unwrap();
    };
    let (done, waits) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if waits.recv_timeout(std::time::Duration::from_secs(60))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            eprintln!("a_view_attaches_as_frames_are_drawn: it hangs");
            std::process::exit(1);
        }
    });
    WgpuDevice::push_error_scope(device, "validation".into()).unwrap();
    for i in 0..200 {
        draw();
        let step = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                step.wait();
                let layer = attach_layer(id);
                step.wait();
                canvas_context::view_gone(id);
                drop(layer);
            });
            step.wait();
            while views::get(id).is_none() {
                std::hint::spin_loop();
            }
            std::thread::sleep(std::time::Duration::from_micros(i * 10));
            draw();
            draw();
            step.wait();
        });
        assert!(views::get(id).is_none());
    }
    drop(done);
    let error = WgpuDevice::pop_error_scope(device).unwrap();
    assert!(error.is_null(), "{error}");
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
}

#[cfg(target_os = "macos")]
#[test]
fn a_frame_drawn_as_its_view_attached_is_shown() {
    let _alone = alone();
    use objc2_core_foundation::CGSize;

    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let frame = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
    let layer = attach_layer(id);
    assert_eq!(layer.drawableSize(), CGSize::ZERO, "not for a frame's view");
    clear_and_read(device, frame, 64, [1.0, 0.0, 0.0, 1.0], 0, 0);
    let waits = WgpuCanvasContext::present(id).unwrap();
    assert_eq!(layer.drawableSize(), CGSize::new(64.0, 64.0), "shown on it");
    assert!(!waits);
    assert!(!WgpuCanvasContext::show_waiting(id).unwrap());
    canvas_context::view_gone(id);
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
}

#[cfg(target_os = "macos")]
static VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[cfg(target_os = "macos")]
objc2::define_class!(
            #[unsafe(super(objc2::runtime::NSObject))]
    #[name = "NshWebGPUTestWindow"]
    struct Window;

    impl Window {
        #[unsafe(method(window))]
        fn window(&self) -> &Window {
            self
        }

        #[unsafe(method(occlusionState))]
        fn occlusion_state(&self) -> usize {
            usize::from(VISIBLE.load(std::sync::atomic::Ordering::SeqCst)) << 1
        }
    }
);

#[cfg(target_os = "macos")]
#[test]
fn a_frame_of_an_occluded_window_is_shown_when_it_is_visible() {
    let _alone = alone();
    use objc2::{AnyThread, msg_send, rc::Retained};
    use std::sync::atomic::Ordering;

    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    WgpuCanvasContext::configure(id, configuration(device, json!({}), 64, 64)).unwrap();
    let layer = attach_layer(id);
    // SAFETY: NSObject's init; a layer does not retain its delegate, which
    let window: Retained<Window> = unsafe { msg_send![Window::alloc(), init] };
    let _: () = unsafe { msg_send![&*layer, setDelegate: &*window] };

    VISIBLE.store(false, Ordering::SeqCst);
    let draw = || {
        let frame = WgpuCanvasContext::get_current_texture(id, 64, 64).unwrap();
        clear_and_read(device, frame, 64, [1.0, 0.0, 0.0, 1.0], 0, 0);
        WgpuCanvasContext::present(id).unwrap()
    };
    assert!(draw(), "it waits");
    assert!(
        WgpuCanvasContext::show_waiting(id).unwrap(),
        "and still does"
    );
    VISIBLE.store(true, Ordering::SeqCst);
    assert!(
        !WgpuCanvasContext::show_waiting(id).unwrap(),
        "until it shows"
    );
    assert!(!draw(), "a frame of a visible window does not wait");
    VISIBLE.store(false, Ordering::SeqCst);
    assert!(draw());
    canvas_context::view_gone(id);
    assert!(!WgpuCanvasContext::show_waiting(id).unwrap());
    let _: () = unsafe { msg_send![&*layer, setDelegate: std::ptr::null::<Window>()] };
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
}

#[cfg(windows)]
fn composition_surface() -> wgpu::Surface<'static> {
    use windows::Win32::Graphics::DirectComposition::DCompositionCreateSurfaceHandle;

    // SAFETY: a plain call; the handle lives as long as the process.
    let handle = unsafe { DCompositionCreateSurfaceHandle(0x3, None) }.expect("a handle");
    // SAFETY: as above.
    unsafe {
        nsh_webgpu::instance::instance()
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::SurfaceHandle(handle.0))
    }
    .expect("a surface for the handle")
}

#[cfg(windows)]
fn swap_chain_support() -> Result<(), String> {
    let surface = composition_surface();
    let adapter = nsh_webgpu::instance::request_adapter(&Default::default()).expect("an adapter");
    let (device, _queue) = runtime()
        .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: nsh_webgpu::instance::default_limits(&adapter),
            ..Default::default()
        }))
        .expect("a device");
    let config = surface
        .get_default_config(&adapter, 64, 64)
        .ok_or("the adapter offers no format for it")?;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(&device, &config);
    match runtime().block_on(scope.pop()) {
        Some(error) => Err(format!("{}: {error}", adapter.get_info().name)),
        None => Ok(()),
    }
}

#[cfg(windows)]
#[test]
fn a_canvas_moves_from_one_device_to_another() {
    let _alone = alone();
    use nsh_webgpu::surface::views;

    if let Err(missing) = swap_chain_support() {
        eprintln!("skipped: no swap chain on a composition surface handle: {missing}");
        return;
    }
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    views::attach(id, composition_surface(), 64, 64);

    let (first, second) = (device(), device());
    for (device, size) in [
        (first, 64),
        (second, 64),
        (second, 48),
        (first, 1),
        (second, 64),
    ] {
        WgpuCanvasContext::configure(id, configuration(device, json!({}), size, size)).unwrap();
        for _ in 0..4 {
            let frame = WgpuCanvasContext::get_current_texture(id, size, size).unwrap();
            assert_eq!(
                clear_and_read(device, frame, size, [1.0, 0.0, 0.0, 1.0], 0, 0),
                [255, 0, 0, 255],
            );
            WgpuCanvasContext::present(id).unwrap();
        }
        WgpuCanvasContext::get_current_texture(id, size, size).unwrap();
    }
    for device in [first, second] {
        let entry = nsh_webgpu::api::device::DeviceEntry::get(device).expect("the device");
        assert!(
            entry
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .is_ok()
        );
    }
    device();
    canvas_context::view_gone(id);
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_surface_that_cannot_be_configured_is_an_error_not_a_panic() {
    let _alone = alone();
    let device = device();
    let id = WgpuCanvasContext::allocate_context_id();
    WgpuCanvasContext::make(id).unwrap();
    #[cfg(windows)]
    nsh_webgpu::surface::views::attach(id, composition_surface(), 64, 64);
    #[cfg(target_os = "macos")]
    let _layer = attach_layer(id);

    let huge = 1 << 20;
    let configured = WgpuCanvasContext::configure(id, configuration(device, json!({}), huge, huge));
    assert_eq!(error_name(configured), "OperationError");
    let frame = WgpuCanvasContext::get_current_texture(id, huge, huge);
    let error = frame.expect_err("no frame from an unconfigured surface");
    assert!(
        error.starts_with("OperationError: the canvas surface cannot be configured"),
        "{error}"
    );

    canvas_context::view_gone(id);
    WgpuCanvasContext::destroy_context(id);
    WgpuCanvasContext::release(id);
}
