import { View } from "nsh";
import { Canvas, type CanvasRef } from "nsh-webgpu";

async function clear(canvas: CanvasRef) {
  const adapter = await navigator.gpu.requestAdapter();
  const device = await adapter!.requestDevice();
  const context = canvas.getContext("webgpu")!;
  context.configure({ device, format: navigator.gpu.getPreferredCanvasFormat() });

  const encoder = device.createCommandEncoder();
  const view = context.getCurrentTexture().createView();
  encoder.beginRenderPass({ colorAttachments: [{ view, loadOp: "clear", storeOp: "store" }] }).end();
  device.queue.submit([encoder.finish()]);
  context.present();
}

export function Screen() {
  return (
    <View style={{ flex: 1 }}>
      <Canvas ref={(canvas) => canvas && void clear(canvas)} style={{ flex: 1 }} />
    </View>
  );
}
