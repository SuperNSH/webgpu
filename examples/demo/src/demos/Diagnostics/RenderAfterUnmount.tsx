import { cleanup, signal, View } from "nsh";
import { Canvas, requestAnimationFrame } from "nsh-webgpu";
import { ActionButton } from "../../ui";

import { DiagnosticScreen, drawClearFrame, initGPU, useDiagnosticLog } from "./surfaceLifecycle";

export const RenderAfterUnmount = () => {
  const { log, append } = useDiagnosticLog();
  const mounted = signal(true);
  let running = true;
  let started = false;
  let gpuDevice: GPUDevice | undefined;
  cleanup(() => {
    running = false;
    gpuDevice?.destroy();
  });

  return (
    <DiagnosticScreen
      description={
        "A frame loop renders into the canvas and keeps running after the canvas unmounts. Expected: the context " +
        "detaches and falls back to offscreen rendering. On a broken build the next frame uses the freed native " +
        "surface and crashes."
      }
      controls={
        <ActionButton
          testID="unmount-toggle"
          label={mounted() ? "Unmount canvas" : "Remount canvas"}
          onPress={() => mounted.update((m) => !m)}
        />
      }
      canvas={
        mounted() ? (
          <Canvas
            ref={(canvas) => {
              if (!canvas || started) return;
              started = true;
              let frame = 0;
              (async () => {
                const { device, format } = await initGPU(append);
                gpuDevice = device;
                const ctx = canvas.getContext("webgpu")!;
                ctx.configure({ device, format, alphaMode: "premultiplied" });
                append("rendering, unmount the canvas while the loop keeps going");
                const loop = () => {
                  if (!running) {
                    return;
                  }
                  try {
                    drawClearFrame(device, ctx, frame++);
                    if (frame % 120 === 0) {
                      append(`frame ${frame} ok`);
                    }
                  } catch (e) {
                    append(`frame ${frame}: ${e}`);
                  }
                  requestAnimationFrame(loop);
                };
                loop();
              })().catch((e: unknown) => append(`${e}`));
            }}
            style={{ flex: 1 }}
            android={{ backingView: "TextureView" }}
          />
        ) : (
          <View style={{ flex: 1 }} />
        )
      }
      log={log()}
    />
  );
};
