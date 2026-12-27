---
title: Overview & Installation
summary: The WebGPU API for Native Shell apps, ported from react-native-webgpu and run on wgpu.
---

## What it is

`nsh-webgpu` gives a Native Shell TSX app `navigator.gpu`, the `GPU*` classes and a `<Canvas>` you can draw into. It is a port of [react-native-webgpu](https://github.com/wcandillon/react-native-webgpu) with the same JavaScript API, running on [wgpu](https://wgpu.rs) instead of Dawn. On the web the browser's own WebGPU is used.

The Rust crate is the native half of the package. It does not wrap wgpu in a new Rust API. It only offers [a small interop module](/webgpu/latest/docs/guides/rust-interop/) for sharing devices and textures with your own Rust code.

## Installation

In a TSX app:

```bash
nsh add nsh-webgpu
```

Rust code that uses the interop module also adds the crate:

```bash
cargo add nsh-webgpu
```

Every app that uses the package builds Rust, so you need a Rust toolchain. A web build also needs `llvm-ar` and a clang that targets wasm. A Linux development host needs GStreamer, GTK 4 and WebKitGTK. See the [README](https://github.com/SuperNSH/webgpu/blob/master/README.md#install).

## Quick start

Importing from `nsh-webgpu` installs the globals. Draw once the canvas ref is set.

```tsx
import { mount, View } from "nsh";
import { Canvas, type CanvasRef } from "nsh-webgpu";

async function clear(canvas: CanvasRef) {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  const device = await adapter.requestDevice();
  const context = canvas.getContext("webgpu")!;
  context.configure({ device, format: navigator.gpu.getPreferredCanvasFormat() });

  const encoder = device.createCommandEncoder();
  const pass = encoder.beginRenderPass({
    colorAttachments: [
      { view: context.getCurrentTexture().createView(), clearValue: [0.2, 0.4, 0.8, 1], loadOp: "clear", storeOp: "store" },
    ],
  });
  pass.end();
  device.queue.submit([encoder.finish()]);
  context.present();
}

function App() {
  return (
    <View style={{ flex: 1 }}>
      <Canvas ref={(canvas) => canvas && void clear(canvas)} style={{ flex: 1 }} />
    </View>
  );
}

mount(App);
```

Call `context.present()` after you submit.

## Platform support

| Platform | Backend | Tested on |
|---|---|---|
| macOS | Metal | Apple Silicon |
| iOS | Metal | Simulator |
| Android | Vulkan, else GLES | Emulator, on GLES |
| Windows | DX12, Vulkan, GL | DX12 on a software adapter |
| Linux | Vulkan, GL | Vulkan on a software adapter |
| Web | The browser's WebGPU | Chromium |

The project reports no testing on a physical iPhone or Android device, or a hardware GPU on Windows, Linux or Android.

## Limits

- Exports that wgpu cannot back keep their names and throw an error with code `ERR_WEBGPU_UNSUPPORTED`. These include `importDevice`, `adoptTexture`, `createNativeBuffer`, `createNativeBufferFromPointer`, `createTestVideoPlayer`, shared texture memory and fences.
- `NativeBufferView` works on the web only.
- External textures work on Metal and DX12 only.
- Linux copies each frame back to the CPU to show it.
- Android emulator canvases are opaque.
- There are no worklets.

The export by export list is in [parity.md](https://github.com/SuperNSH/webgpu/blob/master/docs/parity.md).

## Windows shaders

wgpu uses the system FXC compiler unless it finds DXC, and FXC rejects some valid WGSL. On x86_64 MSVC you can turn on DXC:

```bash
nsh add nsh-webgpu --features static-dxc
```
