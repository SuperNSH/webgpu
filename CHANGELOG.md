# Changelog

## [0.6.2] - 2026-12-30

### Fixed

- A live `GPUDevice` no longer leaves `Core::async_calls_pending()` true while idle: `WgpuDevice::watch` now spawns its event watcher through `ModuleCx` instead of holding an `async` call open, while still delivering off-thread `uncapturederror` and `device.lost` events.

## [0.6.1] - 2026-12-30

### Changed

- Updated NSH dependencies to 0.12.0.

## [0.6.0] - 2026-12-28

### Breaking

- `GPUOffscreenCanvas` follows `configure()`: its default usage no longer has `TEXTURE_BINDING`, so an app that samples the canvas must ask for it, and the context's `getTexture()` is gone.
- `createImageBitmap` applies EXIF orientation unless `imageOrientation` is `"none"`, and converts ICC profiles to sRGB unless `colorSpaceConversion` is `"none"`, so photos can come out with another size and orientation.
- Canvas `configure()` and `getCurrentTexture()` throw `OperationError` when the surface cannot be configured, instead of panicking inside wgpu.
- `maxDrawCount`, render bundle debug group balance and unsupported texture view swizzles are validated.
- `NativeBufferPixelFormat` gains `rgba8` and `rgbaf16`, which breaks exhaustive switches.
- Native buffer, shared texture memory and `forceLossForTesting` calls work instead of throwing `ERR_WEBGPU_UNSUPPORTED`.
- Rust `api`: `ExternalTextureEntry.external_texture` is now `source`, `WgpuExternalTexture::supported` is removed, and `RenderBundleEntry` has a new field `draws`.

### Added

- `deviceFromId()` for a device that Rust registered.
- `importSharedTextureMemory`, `createNativeBuffer`, `createNativeBufferFromPointer` (macOS, iOS), and `NativeBufferView` off the web. `createNativeBuffer` returns a memory buffer, so shared texture memory over it copies.
- `NativeBuffer` as a source of `importExternalTexture` and `copyExternalImageToTexture`.
- GIF and BMP decoding.

### Changed

- Devices enable immediates when the adapter has them.
- `importExternalTexture` no longer requires wgpu's `EXTERNAL_TEXTURE` feature.
- The Linux canvas follows resizes without a frame tick callback.

### Fixed

- WebGPU no longer freezes on Android phones whose ROM pairs an Adreno 5xx Vulkan driver with a shader compiler library of another version: it uses OpenGL ES there. If either version cannot be read, drivers 512.331 and older are treated this way.
- Errors and device loss raised off the JavaScript thread are delivered, and the uncaptured error warning appears once no listener is left.
- A `GPUTexture` is accepted as a render pass view.
- Display P3 and extended canvases are converted where the surface cannot show them (Windows, Linux, Android).
- A native buffer can be released right after it is presented or imported, and one that is collected without `release()` no longer leaks its surface. The `handle` of a released buffer throws.
- `NativeBufferView.present` copies an `ImageBitmap` at once, and a mounted view gets a new device after a device loss.
- `createNativeBufferFromPointer` refuses a wide-gamut or HDR `colorSpace` instead of ignoring it.
- `importExternalTexture` throws `OperationError` when its copy cannot be made, instead of returning a blank texture, and a failed copy pipeline is not cached.
- Metal memory use and adapter architecture are reported.

## [0.5.0] - 2026-12-27

### Added

- `CanvasRef.getStats()` reporting frame timing and surface metadata (`presentFailures` is always `0` because `wgpu::Queue::present` returns `()`; `frames` is `null` on the web).
- `GPUAdapterInfo.backend`, `type`, `vkDriverVersion`, and `memoryHeaps` (`vkDriverVersion` and `memoryHeaps` are populated on Vulkan only).
- `getGpuMemory(device)` tracking app-created textures, buffers, MSAA textures, and depth/stencil textures alongside `wgpu`'s allocator report (`allocated`/`used` are `0` on Metal and GL).
- `#[ignore]` Rust benchmark test in `tests/perf_hot_paths.rs` covering render-pass batch decode/replay, render-pass begin/end cycles, `WgpuImageBitmap::from_pixels` cropping, and `offscreen::current_texture` cache hits.

### Changed

- Require NSH 0.11.1.
- `requestAdapter({ featureLevel })` now resolves unknown values to `null` and maps `"compatibility"` to the core adapter (wgpu 30.0.2 has no compatibility-level adapters).
- `tsx/internal/batch.ts` reuses a backing `Float64Array` buffer when encoding pass command batches.
- `offscreen::current_texture` avoids cloning the target entry on cache hits and `offscreen::present` avoids cloning the full target state.
- `WgpuQueue::copy_external_image_to_texture` copies full unflipped RGBA8 bitmaps directly via `write_texture` when no alpha or color-space conversion is required.
- `WgpuImageBitmap` crops row slices directly instead of pixel by pixel.

### Fixed

- Apple `CAMetalLayer` now sets `toneMapMode`, `preferredDynamicRange`, and `contentsHeadroom` dynamically via `dlsym` and `respondsToSelector:` so `"standard"` tone mapping requests SDR headroom without failing on older OS versions (XDR clipping not yet verified on physical hardware).
- Android canvases vote for the display's maximum refresh rate while animating via an API 31+ `SurfaceControl` patch (`TextureView`) or API 30+ `Surface.setFrameRate` (`SurfaceView`) (physical 120 Hz device verification pending).

## [0.4.0] - 2026-12-24

- Require NSH 0.11.0.

## [0.3.0] - 2026-12-18

### Added

- `offscreen::read_texture_into` reads a texture synchronously into a caller's buffer, and `Frame::into_rgba8` converts without a copy.
- `interop` (not on the web): `register_external_device`, `device_info`, `texture_handle` and `presented_texture` share wgpu devices and textures with other Rust code.
- `interop::import_iosurface` and `texture_metal_ptr` (Metal), `import_dmabuf` (Vulkan on Linux) and `import_dx12_shared_handle` (Direct3D 12) wrap platform textures as registered wgpu textures; elsewhere they return `ERR_WEBGPU_UNSUPPORTED`.
- A default `surfaces` feature with the platform canvas views. Without it (`default-features = false`) the crate is headless: offscreen canvases only, and no window-system crates. The Windows composition, Direct2D and security bindings are part of `surfaces` too.
- `interop::register_external_device_with` and `ExternalCallbacks` choose whether nsh-webgpu installs its own uncaptured-error and device-lost callbacks on a host device.

### Changed

- `DeviceEntry` and `BufferEntry` wrap their fields in one `Arc` (`DeviceInner`, `BufferInner`, reached through `Deref`), so cloning an entry is one reference count. Fields that were moved out of an entry now need `.clone()`.
- Render and compute passes collect `setPipeline`, `setBindGroup`, buffer, draw, dispatch, viewport, scissor and stencil commands in JS and send them to native in one call at `end()` or before the next non-batched command. Argument errors still throw where the method is called.
- `createCommandEncoder`, `finish`, `createBuffer`, `createView()` and `setBlendConstant` with plain arguments take flat native entries instead of a JSON descriptor; other descriptors keep the checked path and its messages.
- `getCurrentTexture` asks native for the view size only when it changed.
- Offscreen canvases present from the readback's map callback without holding a pending ticket, and the readback staging pool hands out 64 KiB-bucketed buffers, best fit first.
- `copyExternalImageToTexture` swizzles and converts in place, with table-driven sRGB to Display P3 and integer alpha (un)premultiplication that matches exact division.

### Fixed

- Work submitted with nothing awaiting it is polled again, so `onSubmittedWorkDone` callbacks and resource reclaim happen without another call (it stalled on DX12).
- A canvas is configured with the color space its `colorSpace` and `toneMapping` ask for, falling back to what the surface offers. On macOS an `rgba16float` canvas was shown as extended linear sRGB, so sRGB values came out too bright.
- The readback staging pool evicts its oldest buffer instead of refusing new sizes, so a canvas that changes size keeps reusing buffers.
- Android canvases no longer wake on every vsync: they follow their surface through view listeners and detach a destroyed surface inside its callback.
- `register_external_device` keeps the host's uncaptured-error and device-lost callbacks instead of replacing them.
- `import_dmabuf` tracks the imported image as initialized, so wgpu's first barrier no longer discards its pixels.

### Changed

- `interop::import_iosurface`, `import_dmabuf` and `import_dx12_shared_handle` are `unsafe fn`s with documented contracts, and refuse a surface or resource whose size, plane count or pixel format does not match the descriptor.
- wgpu 30 (was 29).
- Require NSH 0.10.1.
- Hot draw-loop descriptors (render passes, bind groups, copies, colours, index formats) are read straight from JSON instead of through `serde_json::from_value`, and `GPUOffscreenCanvas.getImageData()` copies rows in bulk.
- `setVertexBuffer(slot, null)` unbinds the slot instead of binding a new placeholder buffer, offscreen readbacks reuse their staging buffers and one worker thread, and a submit with nothing awaited no longer wakes the poll thread.
- `setBindGroup` hands a `Uint32Array` of dynamic offsets to native code as it is, `offscreen::read_texture` waits on its own submission instead of the poll thread, and reconfiguring a canvas expires its frames from a per-canvas index instead of scanning every texture.

## [0.2.0] - 2026-12-11

Follows react-native-webgpu to v0.27.1 (`cd04f33`).

### Breaking

- `createVideoPlayer` and `CreateVideoPlayerOptions` are `createTestVideoPlayer` and `CreateTestVideoPlayerOptions`, as in the reference. It still throws `ERR_WEBGPU_UNSUPPORTED`.
- `AndroidBackingView` is `"TextureView" | "SurfaceView"`, and `AndroidHardwareBufferViewProps` is gone, as in the reference. Drop `backingView: "HardwareBufferView"`: the canvas was a `TextureView` with it already, and is one by default.
- `NativeBufferViewRef.present` takes `NativeBuffer | CanvasImageSource`. Only code that implements the interface is affected.

### Added

- `purgeGpuResources()`: frees the memory finished GPU work was holding.
- `NativeBufferView` on the web: shows a canvas image source.
- `createNativeBufferFromPointer` takes `{ colorSpace }` (it still throws `ERR_WEBGPU_UNSUPPORTED`).
- `createImageBitmap` with `imageOrientation: "from-image"` applies a photo's EXIF orientation.

### Fixed

- A pending `mapAsync` or `onSubmittedWorkDone` no longer blocks the JS thread's next `submit`, and `mapAsync` no longer waits for work submitted after its own.
- A vertex buffer after a `null` one in a pipeline's `vertex.buffers` is read from its own slot.

## [0.1.0] - 2026-12-10

The first version: react-native-webgpu (`06599f9`) ported to NSH on wgpu 29, for NSH 0.7.

### Added

- `navigator.gpu` and every WebGPU spec class (`GPUAdapter`, `GPUDevice`, `GPUBuffer`, `GPUTexture`, the pipelines, encoders, passes, bundles, query sets, the errors and the flag constants), as TSX classes over the Rust module `nsh-webgpu/native`. `installWebGPU()` puts them on `globalThis` when the package is imported.
- Error scopes, `uncapturederror`, `device.lost`, `GPUPipelineError` from the `*Async` pipeline creators; WebIDL conversion errors as `TypeError`/`RangeError`; wgpu panics turned into `OperationError`.
- `<Canvas>` with `getContext("webgpu")`, `present()`, `getNativeSurface()` and the reference's props (`colorSpace`, `toneMapping`, `android`). Native views: a `CAMetalLayer` view on macOS and iOS, a `TextureView` or `SurfaceView` on Android, a child `HWND` on Windows, a `gtk::Picture` fed by offscreen frames on Linux, the browser's own WebGPU on the web.
- `requestAnimationFrame` / `cancelAnimationFrame` on NSH's frame clock.
- The hooks and provider: `useDevice`, `useCanvasRef`, `useSurface`, `GPUDeviceProvider`, `useMainDevice`, `warnIfNotHardwareAccelerated`, `useNativeBufferSize`, as NSH signals with the reference's names and return shapes.
- `GPUOffscreenCanvas` with `getImageData()`, which works for any width (the reference's needs a multiple of 64).
- `createImageBitmap` (PNG, JPEG, WebP bytes, `ImageData`, crop, resize, `flipY`, premultiplication), `copyExternalImageToTexture`, `importExternalTexture` from a `GPUTexture`.
- `createTestVideoFrame` (bgra8 and nv12, in memory), `getPreferredHighBitDepthCanvasFormat`, `WebGPUModule`.
- Kept by name, throwing `ERR_WEBGPU_UNSUPPORTED`: `importDevice`, `adoptTexture`, `createVideoPlayer`, `createNativeBuffer`, `createNativeBufferFromPointer`, `NativeBufferView`, `GPUTexture.nativePointer`. See `docs/parity.md`.
- Tests: cargo tests on the GPU and `nsh test` in `examples/headless`, porting the reference's specs and comparing against its snapshots. Examples: `examples/canvas-apple`, `canvas-native`, `canvas-web`.
- CI (`.github/workflows/ci.yml`), a `justfile` for the gates, the guides in `docs/guide/`.

### Known gaps

- `GPUDevice.importSharedTextureMemory`, `GPUDevice.importSharedFence` and `GPUQueue.drawElementImageToTexture` exist and throw (reject) `ERR_WEBGPU_UNSUPPORTED`.
- Android: run on an emulator (GLES) only; no physical device.
- The Stanford dragon mesh, demo data of the gallery only, has no licence beyond Stanford's acknowledgement (`NOTICE.md`).

### Fixed (phase 4c, after the audit in `docs/audit/REPORT.md`)

- `NOTICE.md` and `examples/gallery/LICENSES.md`: react-native-webgpu's MIT notices, @webgpu/types, webgpu-samples, wgpu-matrix, the gallery's assets.
- `device.destroy()` releases the device's id and listeners; a device the app drops is collected and released (weak listeners, a `FinalizationRegistry`).
- `<Canvas>` sets its ref once mounted and laid out, sets it to `null` on unmount, and `getContext()` on an unmounted canvas throws `[WebGPU] Cannot get context before mount`, as the reference's; a destroyed context id is never made again. `children` are accepted (not rendered), `NativeProps` is exported, and the change warnings are development-only, with the reference's Android ones.
- `useSurface()` follows the canvas's mount, layout, surface attach and unmount.
- The reference's `declare global` augmentations of the WebGPU types.
- `createTestVideoFrame(width, height)` has the reference export's signature.
- Overflow-checked buffer ranges, the Android window released after its surface is replaced, a replaced surface dropped outside the views lock, `Wgpu.release` guarded, a ticket dropped when its wait gives up; Cargo metadata.

### NSH 0.7

- NSH comes from crates.io, its release 0.7, instead of a nightly's commit. An app needs no Rust crate of its own: `nsh add github:SuperNSH/webgpu` is enough.
- The gallery runs in a real window on macOS, Windows and Linux in CI (`.github/workflows/onscreen.yml`: its tests with `nsh test --target`, and a picture of each page).
- A canvas drawn once is always shown: a frame whose view attached as it was drawn, or whose window was occluded when it was presented, never was (Storage Buffer Vertices was blank in one run in CI). The On screen workflow fails on a blank page (`scripts/blank.py`).
- The UI thread (a view attaching) and the JS thread configure and acquire a canvas's surface in turn. At once, the second got "Surface image is already acquired" (Android, the gallery's Surface Churn under load) or waited for a drawable forever (Metal, in a test).
- Web: `<Canvas>` sets its ref once the `<canvas>` is in the page. It came at the first layout, when `getContext()` still returned `null` (found by the gallery's Surface Churn).
- Web: `createImageBitmap` reads encoded bytes (an `ArrayBuffer` or a view) too, as its types say; the browser's takes a `Blob` only.
- Android (GLES): a buffer is read through a fresh copy each time it is mapped. The emulator's driver gave the first map's bytes again after a later copy into the buffer, with no error (found by the gallery's MNIST Inference).

### Fixed (the gallery in desktop windows)

- Windows: reconfiguring or resizing a canvas no longer fails (`ResizeBuffers`, "window is in use") while JS still holds a past frame's texture or view; they expire, as the spec says.
- Windows and Android: a canvas can be configured with one device and then another. The swap chain stayed the first device's, for which Windows removed the GPU device and every later `requestAdapter` found none.
- Android (GLES): a canvas with a usage (`COPY_SRC`), view formats or a format its surface lacks renders offscreen and is drawn onto it, instead of losing the usage or failing to configure. `rgb10a2unorm`, what `getPreferredHighBitDepthCanvasFormat()` names there, is a canvas format.
- A canvas whose view goes while JS draws its frame no longer reports a validation error.
- `GPUExtent3D` and `GPUOrigin3D` truncate fractions (`[canvas.width, canvas.height]` on a fractional pixel ratio), as the spec says.
- `canvas.width` / `height` are whole numbers of pixels, as a `<canvas>`'s and the reference's.
- Windows: an `rgba16float` canvas shows its colors as they are (a float swap chain takes them as linear light: 55 showed as 128).
- Windows: the crate feature `static-dxc` compiles shaders with DXC; the system's FXC refuses some valid WGSL (the gallery's Wireframe).

### Fixed (every platform on screen)

- NSH nightly `589a60f`: on Linux, `requestAnimationFrame` fires (it never did on `f577c51`).
- Linux and Android: concurrent `requestAdapter()` calls no longer panic in wgpu's EGL code.
- Windows, Linux and Android: a device's memory blocks start at 8 MB and grow (wgpu's default takes 256 MB + 64 MB at once).
- Windows: with DX12 the canvas is a composition visual: `alphaMode: "premultiplied"` works and NSH draws over it. The instance there is DX12's alone when it yields an adapter.
- Rust 1.100: no warning in the crate or its manifest.

### Fixed (phase 4a)

- The crate is the repository's root (`Cargo.toml`, `nsh.json`), so `nsh add github:SuperNSH/webgpu` and `nsh add --path <checkout>` read it.
- Leaving a page with an acquired, unpresented frame no longer aborts the macOS/iOS host (the frame ends before its surface is dropped; Android and Windows shared the order).
- Unmounting `<Canvas>` no longer unconfigures its context: it renders offscreen, as the reference's.
- `createRenderPipelineAsync` / `createComputePipelineAsync` compile off the JS thread.
- `createImageBitmap` is declared in the package's types.

### Since

- Publish `nsh-webgpu` to crates.io: the Changelog Release and Publish workflows, and CI packages the crate.
- Move the examples to the standard `examples/demo` and `examples/tsx-app`, with the standard app ids and `capabilities`.
- Require NSH 0.9.0 for the crate, the examples' native hosts and CI, and adopt the standard CI jobs: format, rust,
  package, cross-check, typescript, demo, the `latest` release and Pages.
- CI run [48477745702](https://github.com/SuperNSH/webgpu/actions/runs/48477745702) passed every Linux, Windows, Android and web job, including packaging the crate.
