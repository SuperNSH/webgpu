import "nsh-webgpu";
import { describe, expect, test } from "nsh/test";
import type { CanvasStats } from "nsh-webgpu";
import { WgpuCanvasContext } from "nsh-webgpu/native";
import { makeCanvasContext } from "../../tsx/api/GPUCanvasContext";
import {
  allocateContextIdWeb,
  contextIdToId,
  type DomElement,
  getCanvasStatsWeb,
  makeWebGPUCanvasContextWeb,
} from "../../tsx/surface/web";

describe("Canvas statistics", () => {
  test("counts an acquired buffer once and keeps offscreen frames separate", async () => {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) throw new Error("No adapter");
    const device = await adapter.requestDevice();
    const id = WgpuCanvasContext.allocateContextId();
    const read = () => WgpuCanvasContext.getCanvasStats(id) as CanvasStats;
    const format = navigator.gpu.getPreferredCanvasFormat();
    try {
      const empty = read();
      expect(empty.surface).toBeNull();
      expect(empty.frames).toEqual({
        timeToFirstFrame: null,
        presented: 0,
        acquired: 0,
        offscreenAcquisitions: 0,
        acquireFailures: 0,
        presentFailures: 0,
        totalAcquisitionTime: 0,
        totalPresentationTime: 0,
      });

      const ctx = makeCanvasContext(id, 16, 8);
      ctx.configure({ device, format });
      const configured = read();
      expect(configured.frames).toEqual(empty.frames);
      expect(configured.surface).toEqual({
        pixelWidth: 16,
        pixelHeight: 8,
        format,
        bytesPerBuffer: 512,
        attached: false,
      });

      ctx.getCurrentTexture();
      ctx.getCurrentTexture();
      ctx.present();
      ctx.present();
      const first = read();
      expect(first.surface).toEqual({
        pixelWidth: 16,
        pixelHeight: 8,
        format,
        bytesPerBuffer: 512,
        attached: false,
      });
      expect(first.frames).toMatchObject({
        timeToFirstFrame: null,
        presented: 0,
        acquired: 1,
        offscreenAcquisitions: 1,
        acquireFailures: 0,
        presentFailures: 0,
        totalPresentationTime: 0,
      });
      expect(typeof first.frames!.totalAcquisitionTime).toBe("number");
      expect(first.frames!.totalAcquisitionTime).toBeGreaterThanOrEqual(0);

      WgpuCanvasContext.destroyContext(id);
      const retired = read();
      expect(retired.frames).toEqual(first.frames);
      expect(retired.surface).toEqual(first.surface);

      ctx.configure({ device, format: "rgba16float" });
      ctx.canvas.width = 32;
      ctx.getCurrentTexture();
      const second = read();
      expect(second.surface).toEqual({
        pixelWidth: 32,
        pixelHeight: 8,
        format: "rgba16float",
        bytesPerBuffer: 2048,
        attached: false,
      });
      expect(second.frames?.acquired).toBe(2);
      expect(second.frames?.offscreenAcquisitions).toBe(2);
      expect(second.frames!.totalAcquisitionTime).toBeGreaterThanOrEqual(first.frames!.totalAcquisitionTime);

      ctx.unconfigure();
      const last = read();
      expect(last.frames).toEqual(second.frames);
      expect(last.surface).toBeNull();
      expect(last.timestamp).toBeGreaterThanOrEqual(empty.timestamp);
    } finally {
      WgpuCanvasContext.destroyContext(id);
      WgpuCanvasContext.release(id);
    }
  });

  test("web getCanvasStatsWeb returns frames: null without claiming or resizing the canvas", () => {
    const missing = getCanvasStatsWeb(999_999);
    expect(typeof missing.timestamp).toBe("number");
    expect(missing.frames).toBeNull();
    expect(missing.surface).toBeNull();

    const globals = globalThis as { document?: unknown };
    const hadDocument = "document" in globals;
    const previousDocument = globals.document;
    const id = allocateContextIdWeb();
    let getContextCalls = 0;
    let setAttributeCalls = 0;
    let width = 16;
    let height = 8;
    let config: { format: GPUTextureFormat } | null = { format: "bgra8unorm" };
    const fakeContext = {
      getConfiguration: () => config,
    };
    const canvas: DomElement = {
      id: contextIdToId(id),
      get width() {
        return width;
      },
      get height() {
        return height;
      },
      clientWidth: 16,
      clientHeight: 8,
      style: {},
      appendChild() {},
      getAttribute(name: string) {
        if (name === "width") return String(width);
        if (name === "height") return String(height);
        return null;
      },
      setAttribute(name: string, value: string) {
        setAttributeCalls += 1;
        if (name === "width") width = Number(value);
        if (name === "height") height = Number(value);
      },
      getContext() {
        getContextCalls += 1;
        return fakeContext;
      },
      addEventListener() {},
      removeEventListener() {},
      dispatchEvent: () => false,
      setPointerCapture() {},
      releasePointerCapture() {},
    };
    globals.document = {
      getElementById: (target: string) => (target === canvas.id ? canvas : null),
      querySelector: () => null,
      createElement: () => canvas,
    };
    try {
      const before = getCanvasStatsWeb(id);
      expect(before.frames).toBeNull();
      expect(before.surface).toBeNull();
      expect(getContextCalls).toBe(0);
      expect(setAttributeCalls).toBe(0);

      expect(makeWebGPUCanvasContextWeb(id, 16, 8)).not.toBeNull();
      expect(getContextCalls).toBe(1);
      expect(setAttributeCalls).toBe(0);

      const bgra = getCanvasStatsWeb(id);
      expect(bgra.frames).toBeNull();
      expect(bgra.surface).toEqual({
        pixelWidth: 16,
        pixelHeight: 8,
        format: "bgra8unorm",
        bytesPerBuffer: 512,
        attached: true,
      });
      expect(getContextCalls).toBe(1);
      expect(setAttributeCalls).toBe(0);

      config = { format: "rgba16float" };
      const float16 = getCanvasStatsWeb(id);
      expect(float16.frames).toBeNull();
      expect(float16.surface).toEqual({
        pixelWidth: 16,
        pixelHeight: 8,
        format: "rgba16float",
        bytesPerBuffer: 1024,
        attached: true,
      });

      config = null;
      const unconfigured = getCanvasStatsWeb(id);
      expect(unconfigured.frames).toBeNull();
      expect(unconfigured.surface).toBeNull();
    } finally {
      if (hadDocument) globals.document = previousDocument;
      else delete globals.document;
    }
  });
});
