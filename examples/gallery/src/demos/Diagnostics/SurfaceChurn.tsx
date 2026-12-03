import { cleanup, effect, signal, View } from "nsh";
import type { CanvasRef } from "nsh-webgpu";
import { Canvas, requestAnimationFrame } from "nsh-webgpu";
import { ActionButton } from "../../ui";

import { type DiagnosticGPU, DiagnosticScreen, drawClearFrame, initGPU, useDiagnosticLog } from "./surfaceLifecycle";

export const SurfaceChurn = () => {
  const { log, append } = useDiagnosticLog();
  const running = signal(false);
  const epoch = signal(0);
  const deviceRef: { current: DiagnosticGPU | null } = { current: null };
  let live: { current: boolean } = { current: false };
  cleanup(() => {
    live.current = false;
    deviceRef.current?.device.destroy();
  });

  effect(() => {
    if (!running()) {
      live.current = false;
      return;
    }
    const interval = setInterval(() => {
      epoch.update((e) => e + 1);
    }, 400);
    cleanup(() => clearInterval(interval));
  });

  const start = (canvas: CanvasRef, current: number) => {
    live.current = false;
    const mine = { current: true };
    live = mine;
    let frame = 0;
    (async () => {
      if (deviceRef.current === null) {
        deviceRef.current = await initGPU(append);
      }
      const { device, format } = deviceRef.current;
      if (!mine.current) {
        return;
      }
      const ctx = canvas.getContext("webgpu")!;
      ctx.configure({ device, format, alphaMode: "premultiplied" });
      if (current % 10 === 0) {
        append(`epoch ${current}`);
      }
      const loop = () => {
        if (!mine.current) {
          return;
        }
        try {
          drawClearFrame(device, ctx, current * 24 + frame++);
        } catch (e) {
          append(`epoch ${current} frame ${frame}: ${e}`);
        }
        requestAnimationFrame(loop);
      };
      loop();
    })().catch((e: unknown) => append(`epoch ${current}: ${e}`));
  };

  return (
    <DiagnosticScreen
      description={
        "Remounts the canvas every 400ms while rendering every frame, flipping the Android backing view every " +
        "third remount. Expected: flicker, but no crash and no validation errors. Leave it running for a minute."
      }
      controls={
        <ActionButton
          testID="churn-toggle"
          label={running() ? "Stop churn" : "Start churn"}
          onPress={() => running.update((r) => !r)}
        />
      }
      canvas={
        running() ? (
          (() => {
            const current = epoch();
            return (
              <Canvas
                ref={(canvas) => {
                  if (canvas) start(canvas, current);
                }}
                style={{ flex: 1 }}
                android={{ backingView: Math.floor(current / 3) % 2 !== 0 ? "SurfaceView" : "TextureView" }}
              />
            );
          })()
        ) : (
          <View style={{ flex: 1 }} />
        )
      }
      log={log()}
    />
  );
};
