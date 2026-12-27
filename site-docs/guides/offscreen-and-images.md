---
title: Offscreen Rendering & Images
summary: Render without a view, read pixels back, and load encoded images as textures.
---

## Offscreen canvas

`GPUOffscreenCanvas` renders into a texture you can read back.

```tsx
import { GPUOffscreenCanvas } from "nsh-webgpu";

export async function render(device: GPUDevice) {
  const canvas = new GPUOffscreenCanvas(64, 64);
  const context = canvas.getContext("webgpu")!;
  context.configure({ device, format: navigator.gpu.getPreferredCanvasFormat() });

  const encoder = device.createCommandEncoder();
  const pass = encoder.beginRenderPass({
    colorAttachments: [
      { view: context.getCurrentTexture().createView(), clearValue: [1, 0, 0, 1], loadOp: "clear", storeOp: "store" },
    ],
  });
  pass.end();
  device.queue.submit([encoder.finish()]);

  return canvas.getImageData();
}
```

`getImageData()` resolves `{ data, width, height, format }`. The bytes are in the texture format's order. `configure` ignores the format you pass and uses the preferred one. `getConfiguration()` throws, and `present()` does nothing.

## Images

On native platforms the package installs `createImageBitmap`, which takes PNG, JPEG or WebP bytes, `ImageData` or another bitmap. Copy the bitmap into a texture with `device.queue.copyExternalImageToTexture`. Video, canvas and image element sources are not supported.

## Testing

There is no mock. `nsh test` runs the real module, and a `<Canvas>` in a headless test renders offscreen. The machine needs a GPU or a software adapter, or `requestAdapter()` resolves `null`.
