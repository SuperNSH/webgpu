---
title: Canvas, Hooks & Render Loop
summary: Get a device, draw every frame, and clean up when the screen goes away.
---

## The canvas

`<Canvas>` takes view props plus `ref`, `colorSpace`, `toneMapping`, `transparent` and `android`. The ref is set after the canvas is mounted and laid out, and set to `null` on unmount. `getContext("webgpu")` before mount throws.

Set `context.canvas.width` and `height` from `clientWidth` and `pixelRatio()` to draw at full resolution.

## Hooks

`useCanvasRef` returns a ref function with a `current` property. `useDevice` starts the adapter and device requests and returns getters that are `null` until ready. They are signals, so read them inside an effect or in JSX. Do not destructure them in the component body.

```tsx
import { cleanup, effect, View } from "nsh";
import { Canvas, useCanvasRef, useDevice } from "nsh-webgpu";

export function Pulse() {
  const state = useDevice();
  const ref = useCanvasRef();

  effect(() => {
    const device = state.device;
    const context = ref.current?.getContext("webgpu");
    if (!device || !context) return;
    context.configure({ device, format: navigator.gpu.getPreferredCanvasFormat() });

    let frame = 0;
    const render = (time: number) => {
      const level = (Math.sin(time / 500) + 1) / 2;
      const encoder = device.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [
          { view: context.getCurrentTexture().createView(), clearValue: [level, 0.2, 0.6, 1], loadOp: "clear", storeOp: "store" },
        ],
      });
      pass.end();
      device.queue.submit([encoder.finish()]);
      context.present();
      frame = requestAnimationFrame(render);
    };
    frame = requestAnimationFrame(render);
    cleanup(() => cancelAnimationFrame(frame));
  });

  return (
    <View style={{ flex: 1 }}>
      <Canvas ref={ref} style={{ flex: 1 }} />
    </View>
  );
}
```

Stop drawing when the app leaves the foreground. The library does not hold GPU work submitted in the background.

## Sharing one device

`GPUDeviceProvider` renders its children once a device exists, and `useMainDevice()` reads it.

```tsx
import { Text } from "nsh";
import { GPUDeviceProvider, useMainDevice } from "nsh-webgpu";

function Label() {
  const { device } = useMainDevice();
  return <Text>{device ? device.label : ""}</Text>;
}

export function Root() {
  return (
    <GPUDeviceProvider deviceDescriptor={{ label: "main" }}>
      <Label />
    </GPUDeviceProvider>
  );
}
```

`useMainDevice()` throws outside a provider.

## Frame statistics

`ref.current.getStats()` returns a timestamp, frame counters and surface details. `frames` is `null` on the web.
