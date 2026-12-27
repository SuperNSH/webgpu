---
title: Hello Triangle
summary: A red triangle drawn into a Canvas.
---

## The screen

```tsx
import { mount, pixelRatio, View } from "nsh";
import { Canvas, type CanvasRef } from "nsh-webgpu";

const shader = `
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  var pos = array<vec2f, 3>(vec2(0.0, 0.5), vec2(-0.5, -0.5), vec2(0.5, -0.5));
  return vec4f(pos[i], 0.0, 1.0);
}
@fragment
fn fs() -> @location(0) vec4f {
  return vec4f(1.0, 0.0, 0.0, 1.0);
}`;

async function draw(canvas: CanvasRef) {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  const device = await adapter.requestDevice();
  const format = navigator.gpu.getPreferredCanvasFormat();

  const context = canvas.getContext("webgpu")!;
  context.canvas.width = context.canvas.clientWidth * pixelRatio();
  context.canvas.height = context.canvas.clientHeight * pixelRatio();
  context.configure({ device, format, alphaMode: "premultiplied" });

  const module = device.createShaderModule({ code: shader });
  const pipeline = device.createRenderPipeline({
    layout: "auto",
    vertex: { module, entryPoint: "vs" },
    fragment: { module, entryPoint: "fs", targets: [{ format }] },
  });

  const encoder = device.createCommandEncoder();
  const pass = encoder.beginRenderPass({
    colorAttachments: [
      {
        view: context.getCurrentTexture().createView(),
        clearValue: [0, 0, 0, 0],
        loadOp: "clear",
        storeOp: "store",
      },
    ],
  });
  pass.setPipeline(pipeline);
  pass.draw(3);
  pass.end();
  device.queue.submit([encoder.finish()]);
  context.present();
}

function HelloTriangle() {
  return (
    <View style={{ flex: 1, backgroundColor: "#3498db" }}>
      <Canvas ref={(canvas) => canvas && void draw(canvas)} style={{ flex: 1 }} />
    </View>
  );
}

mount(HelloTriangle);
```

## More

The repository has [examples/canvas-apple](https://github.com/SuperNSH/webgpu/blob/master/examples/canvas-apple/App.tsx) for a rotating cube and [examples/demo](https://github.com/SuperNSH/webgpu/blob/master/examples/demo/App.tsx) for the ported gallery.
