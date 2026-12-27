---
title: TSX & Rust API
summary: The public exports of nsh-webgpu.
---

## TSX: `nsh-webgpu`

- **WebGPU classes**: `GPU`, `GPUAdapter`, `GPUAdapterInfo`, `GPUDevice`, `GPUQueue`, `GPUBuffer`, `GPUTexture`, `GPUTextureView`, `GPUSampler`, `GPUExternalTexture`, `GPUShaderModule`, `GPUCompilationInfo`, `GPUCompilationMessage`, `GPUBindGroup`, `GPUBindGroupLayout`, `GPUPipelineLayout`, `GPURenderPipeline`, `GPUComputePipeline`, `GPUCommandEncoder`, `GPUCommandBuffer`, `GPURenderPassEncoder`, `GPUComputePassEncoder`, `GPURenderBundleEncoder`, `GPURenderBundle`, `GPUQuerySet`, `GPUCanvasContext`, `GPUSupportedFeatures`, `GPUSupportedLimits`, `WGSLLanguageFeatures`.
- **Constants**: `GPUBufferUsage`, `GPUTextureUsage`, `GPUShaderStage`, `GPUColorWrite`, `GPUMapMode`.
- **Errors**: `GPUError`, `GPUValidationError`, `GPUOutOfMemoryError`, `GPUInternalError`, `GPUPipelineError`, `GPUDeviceLostInfo`, `GPUUncapturedErrorEvent`.
- **Canvas**: `Canvas`, `CANVAS_COMPONENT`, `nativeCanvasProps`, `GPUOffscreenCanvas`, `NativeBufferView` (web only).
- **Hooks and providers**: `useDevice`, `useCanvasRef`, `useSurface`, `useNativeBufferSize`, `warnIfNotHardwareAccelerated`, `GPUDeviceProvider`, `useMainDevice`.
- **Setup and frames**: `installWebGPU`, `WebGPUModule`, `requestAnimationFrame`, `cancelAnimationFrame`.
- **Extensions**: `getGpuMemory` (returns `null` on the web), `purgeGpuResources` (does nothing on the web), `getPreferredHighBitDepthCanvasFormat`, `createTestVideoFrame`, `testVideoFrame`.
- **Always throw `ERR_WEBGPU_UNSUPPORTED`**: `importDevice`, `adoptTexture`, `createNativeBuffer`, `createNativeBufferFromPointer`, `createTestVideoPlayer`.
- **Types**: `CanvasRef`, `CanvasStats`, `NativeCanvas`, `RNCanvasContext`, `CanvasProps`, `AndroidCanvasProps`, and the rest of [types.ts](https://github.com/SuperNSH/webgpu/blob/master/tsx/types.ts).

## Rust: `nsh_webgpu::interop`

Not available on wasm.

- **Devices**: `register_external_device`, `register_external_device_with`, `ExternalCallbacks`, `device_info`, `HalDeviceInfo`.
- **Textures**: `texture_handle`, `presented_texture`, `texture_metal_ptr`.
- **Imports (unsafe)**: `import_iosurface`, `import_dmabuf`, `import_dx12_shared_handle`.

```rust
pub fn register_external_device(device: wgpu::Device, queue: wgpu::Queue, adapter: Option<wgpu::Adapter>) -> Id
pub fn device_info(device_id: Id) -> Result<HalDeviceInfo, NativeError>
pub fn presented_texture(context_id: u32) -> Option<(Id, wgpu::Texture)>
```

The crate also has public modules used by its own native layer (`api`, `surface`, `registry` and others). Treat them as internal.

## Cargo features

| Feature | Default | Does |
|---|---|---|
| `surfaces` | yes | Platform canvas views. |
| `static-dxc` | no | Builds in the DXC shader compiler for DX12. |
