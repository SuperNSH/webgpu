---
title: Rust Interop
summary: Share wgpu devices and textures between nsh-webgpu and your own Rust code.
---

## When to use it

The `nsh_webgpu::interop` module is for Rust code in the same app that already works with wgpu. It is not available on wasm.

```bash
cargo add nsh-webgpu
cargo add wgpu@30
```

Use the same `wgpu` major version as the crate, listed in its [Cargo.toml](https://github.com/SuperNSH/webgpu/blob/master/Cargo.toml).

## Register your device

```rust
use nsh_webgpu::interop::{device_info, register_external_device};

pub fn share(device: wgpu::Device, queue: wgpu::Queue) -> bool {
    let id = register_external_device(device, queue, None);
    device_info(id).is_ok()
}
```

`register_external_device` keeps your error and device-lost callbacks. `register_external_device_with` can install the package's own instead. The package has no TSX call that turns a registered id into a `GPUDevice`.

## Reach textures

- `texture_handle(id)` returns the owning device id and the `wgpu::Texture`.
- `presented_texture(context_id)` returns the last frame presented through an offscreen target, or `None`. The context id comes from `getContextId()` on the canvas ref.

## Import platform textures

These are `unsafe` and return a texture id:

| Function | Works on |
|---|---|
| `import_iosurface` | Metal on macOS and iOS |
| `import_dmabuf` | Vulkan on Linux |
| `import_dx12_shared_handle` | Direct3D 12 on Windows |

Elsewhere they return an unsupported error. `import_dmabuf` exists on Unix only. `texture_metal_ptr` returns `None` away from Apple platforms. Read the safety section of each function in [interop.rs](https://github.com/SuperNSH/webgpu/blob/master/src/interop.rs).

## Headless builds

The default `surfaces` feature holds the platform canvas views. Without it the crate has offscreen canvases only and pulls in no window system crates.
