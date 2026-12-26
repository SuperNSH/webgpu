import "nsh-webgpu";
import { describe, expect, test } from "nsh/test";
import { WgpuCanvasContext, WgpuRenderBundleEncoder } from "nsh-webgpu/native";
import { makeCanvasContext } from "../../tsx/api/GPUCanvasContext";
import { handleOf } from "../../tsx/internal/object";

const VERSION_CHANGED_BIT = 4_294_967_296;

async function requestDevice(): Promise<GPUDevice> {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  return adapter.requestDevice();
}

describe("wave 2 performance paths", () => {
  test("getCurrentTexture skips nativeSize when version is unchanged and fetches it when bit 32 is set", async () => {
    const device = await requestDevice();
    const id = WgpuCanvasContext.allocateContextId();
    const context = makeCanvasContext(id, 8, 8);
    const table = WgpuCanvasContext as unknown as Record<string, unknown>;
    const originalGetCurrent = table.getCurrentTextureWithVersion;
    const originalNativeSize = table.nativeSize;
    const seenVersions: number[] = [];
    const nativeSizeCalls: Array<[number, number]> = [];
    let nextPacked = 999_997;

    table.getCurrentTextureWithVersion = (_contextId: number, _w: number, _h: number, seen: number) => {
      seenVersions.push(seen);
      return nextPacked;
    };
    table.nativeSize = (contextId: number, seen: number) => {
      nativeSizeCalls.push([contextId, seen]);
      return [7, 120, 90];
    };

    try {
      context.configure({ device, format: "bgra8unorm" });

      const first = context.getCurrentTexture();
      expect(handleOf(first, "GPUTexture")).toBe(999_997);
      expect(seenVersions).toEqual([0]);
      expect(nativeSizeCalls).toEqual([]);

      context.present();
      const highId = 0x8000_0005;
      nextPacked = highId + VERSION_CHANGED_BIT;
      const second = context.getCurrentTexture();
      expect(handleOf(second, "GPUTexture")).toBe(highId);
      expect(seenVersions).toEqual([0, 0]);
      expect(nativeSizeCalls).toEqual([[id, 0]]);
      expect([context.canvas.clientWidth, context.canvas.clientHeight]).toEqual([120, 90]);

      context.present();
      nextPacked = 999_998;
      const third = context.getCurrentTexture();
      expect(handleOf(third, "GPUTexture")).toBe(999_998);
      expect(seenVersions).toEqual([0, 0, 7]);
      expect(nativeSizeCalls).toEqual([[id, 0]]);
    } finally {
      table.getCurrentTextureWithVersion = originalGetCurrent;
      table.nativeSize = originalNativeSize;
      context.unconfigure();
      WgpuCanvasContext.destroyContext(id);
    }
  });

  test("GPURenderBundleEncoder.finish uses finishPlain for plain descriptors and falls back for labeled or invalid descriptors", async () => {
    const device = await requestDevice();
    const table = WgpuRenderBundleEncoder as unknown as Record<string, unknown>;
    const originalFinishPlain = table.finishPlain as (encoder: number) => number;
    const originalFinish = table.finish as (encoder: number, descriptor: unknown) => number;
    let finishPlainCalls = 0;
    const finishDescriptors: unknown[] = [];

    table.finishPlain = (encoder: number) => {
      finishPlainCalls += 1;
      return originalFinishPlain(encoder);
    };
    table.finish = (encoder: number, descriptor: unknown) => {
      finishDescriptors.push(descriptor);
      return originalFinish(encoder, descriptor);
    };

    try {
      const make = () => device.createRenderBundleEncoder({ colorFormats: ["rgba8unorm"] });

      const a = make().finish();
      const b = make().finish({});
      const c = make().finish({ label: undefined });
      const d = make().finish({ label: "" });
      expect(finishPlainCalls).toBe(4);
      expect(finishDescriptors).toEqual([]);
      expect([a.label, b.label, c.label, d.label]).toEqual(["", "", "", ""]);

      const named = make().finish({ label: "named" });
      expect(finishPlainCalls).toBe(4);
      expect(finishDescriptors).toEqual([{ label: "named" }]);
      expect(named.label).toBe("named");

      expect(() => make().finish({ label: 123 as unknown as string })).toThrow(TypeError);
      expect(finishPlainCalls).toBe(4);
      expect(finishDescriptors.length).toBe(2);
    } finally {
      table.finishPlain = originalFinishPlain;
      table.finish = originalFinish;
    }
  });

  test("GPURenderBundleEncoder draw and drawIndexed forward positional arguments directly", async () => {
    const device = await requestDevice();
    const encoder = device.createRenderBundleEncoder({ colorFormats: ["rgba8unorm"] });
    const encoderId = handleOf(encoder, "GPURenderBundleEncoder");
    const table = WgpuRenderBundleEncoder as unknown as Record<string, unknown>;
    const originalDraw = table.draw;
    const originalDrawIndexed = table.drawIndexed;
    const drawCalls: unknown[][] = [];
    const drawIndexedCalls: unknown[][] = [];

    table.draw = (...args: unknown[]) => {
      drawCalls.push(args);
    };
    table.drawIndexed = (...args: unknown[]) => {
      drawIndexedCalls.push(args);
    };

    try {
      encoder.draw(3, 2, 1, 4);
      encoder.drawIndexed(6, 3, 2, -1, 5);
      expect(drawCalls).toEqual([[encoderId, 3, 2, 1, 4]]);
      expect(drawIndexedCalls).toEqual([[encoderId, 6, 3, 2, -1, 5]]);
    } finally {
      table.draw = originalDraw;
      table.drawIndexed = originalDrawIndexed;
      encoder.finish();
    }
  });
});
