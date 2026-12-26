import "nsh-webgpu";
import { describe, expect, test } from "nsh/test";
import { Wgpu, WgpuBuffer, WgpuCanvasContext, WgpuDevice } from "nsh-webgpu/native";
import { GPUBufferUsage, GPUValidationError } from "nsh-webgpu";
import { bytesOf } from "../../tsx/api/GPUQueue";
import { wrapCanvasTexture } from "../../tsx/api/GPUTexture";
import { enqueueRelease } from "../../tsx/internal/object";
import { enforceRange, U32_MAX, U64_MAX } from "../../tsx/internal/range";
import { type BufferCanvas, createCanvasFitter } from "../../tsx/surface/webBuffer";

async function requestDevice(): Promise<GPUDevice> {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  return adapter.requestDevice();
}

describe("wave 1 performance paths", () => {
  test("detach passes 0 to ArrayBuffer.prototype.transfer and leaves byteLength 0", async () => {
    const device = await requestDevice();
    const buffer = device.createBuffer({
      size: 16,
      usage: GPUBufferUsage.COPY_SRC,
      mappedAtCreation: true,
    });
    const mapped = buffer.getMappedRange();
    const proto = ArrayBuffer.prototype as ArrayBuffer & { transfer?: (newByteLength?: number) => ArrayBuffer };
    const descriptor = Object.getOwnPropertyDescriptor(proto, "transfer");
    const original = typeof proto.transfer === "function" ? proto.transfer : undefined;
    const transferArgs: unknown[][] = [];
    const bufferTable = WgpuBuffer as unknown as Record<string, unknown>;
    const originalWriteMapped = bufferTable.writeMapped as (id: number, offset: number, bytes: ArrayBuffer | ArrayBufferView) => void;
    const written: unknown[] = [];

    Object.defineProperty(proto, "transfer", {
      configurable: true,
      writable: true,
      value(this: ArrayBuffer, ...args: unknown[]) {
        transferArgs.push(args);
        if (original) return original.apply(this, args as [number?]);
        return new ArrayBuffer(0);
      },
    });
    bufferTable.writeMapped = (id: number, offset: number, bytes: ArrayBuffer | ArrayBufferView) => {
      written.push(bytes);
      return originalWriteMapped(id, offset, bytes);
    };
    try {
      buffer.unmap();
    } finally {
      bufferTable.writeMapped = originalWriteMapped;
      if (descriptor) Object.defineProperty(proto, "transfer", descriptor);
      else delete proto.transfer;
      buffer.destroy();
    }
    expect(transferArgs).toEqual([[0]]);
    expect(written.length).toBe(1);
    expect(written[0]).toBe(mapped);
    if (original) expect(mapped.byteLength).toBe(0);
  });

  test("bytesOf returns input reference when offsets are omitted and writeBuffer rejects unaligned byte lengths", async () => {
    const u8 = new Uint8Array([1, 2, 3, 4]);
    const f32 = new Float32Array([1, 2]);
    const ab = new ArrayBuffer(8);
    const dv = new DataView(ab);
    expect(bytesOf(u8, undefined, undefined)).toBe(u8);
    expect(bytesOf(f32, undefined, undefined)).toBe(f32);
    expect(bytesOf(ab, undefined, undefined)).toBe(ab);
    expect(bytesOf(dv, undefined, undefined)).toBe(dv);

    const f32Slice = bytesOf(f32, 1, 1);
    expect(f32Slice instanceof Uint8Array).toBe(true);
    expect(f32Slice.byteLength).toBe(4);
    const dvSlice = bytesOf(dv, 2, 4);
    expect(dvSlice.byteLength).toBe(4);
    expect(() => bytesOf("bad" as unknown as ArrayBuffer, undefined, undefined)).toThrow(TypeError);
    expect(() => bytesOf(123 as unknown as ArrayBuffer, 0, 1)).toThrow(TypeError);

    const device = await requestDevice();
    const target = device.createBuffer({ size: 16, usage: GPUBufferUsage.COPY_DST });
    try {
      expect(() => device.queue.writeBuffer(target, 0, new Uint8Array([1, 2, 3]))).toThrow("multiple of 4");
      expect(() => device.queue.writeBuffer(target, 0, new ArrayBuffer(6))).toThrow("multiple of 4");
      device.queue.writeBuffer(target, 0, new Uint8Array(4));
      device.queue.writeBuffer(target, 4, new ArrayBuffer(4));
    } finally {
      target.destroy();
    }
  });

  test("enforceRange handles uint32 fast path, -0, truncation, NaN, negatives, and custom max", () => {
    expect(enforceRange(0, "x")).toBe(0);
    expect(Object.is(enforceRange(-0, "x"), 0)).toBe(true);
    expect(enforceRange(42, "x", U32_MAX)).toBe(42);
    expect(enforceRange(U32_MAX, "x", U32_MAX)).toBe(U32_MAX);
    expect(enforceRange(U32_MAX + 1, "x", U64_MAX)).toBe(U32_MAX + 1);
    expect(() => enforceRange(U32_MAX + 1, "x", U32_MAX)).toThrow(TypeError);
    expect(enforceRange(42.5, "x")).toBe(42);
    expect(() => enforceRange(Number.NaN, "x")).toThrow(TypeError);
    expect(() => enforceRange(-1, "x")).toThrow(TypeError);
    expect(enforceRange(10, "x", 10)).toBe(10);
    expect(() => enforceRange(11, "x", 10)).toThrow(TypeError);
    expect(enforceRange("7", "x")).toBe(7);
  });

  test("drainErrors calls WgpuDevice.drain once without calling takeUncapturedErrors or lostInfo", async () => {
    const device = await requestDevice();
    const table = WgpuDevice as unknown as Record<string, unknown>;
    const originalDrain = table.drain;
    const originalTake = table.takeUncapturedErrors;
    const originalLost = table.lostInfo;
    let drainCalls = 0;
    let takeCalls = 0;
    let lostCalls = 0;
    let next: unknown = null;
    const seen: unknown[] = [];
    const listener = (event: Event) => {
      seen.push((event as GPUUncapturedErrorEvent).error);
    };
    device.addEventListener("uncapturederror", listener);

    table.drain = () => {
      drainCalls += 1;
      return next;
    };
    table.takeUncapturedErrors = () => {
      takeCalls += 1;
      return [];
    };
    table.lostInfo = () => {
      lostCalls += 1;
      return null;
    };
    try {
      (device as unknown as { drainErrors(): void }).drainErrors();
      expect([drainCalls, takeCalls, lostCalls]).toEqual([1, 0, 0]);

      next = { errors: [{ kind: "validation", message: "boom" }], lost: null };
      (device as unknown as { drainErrors(): void }).drainErrors();
      expect([drainCalls, takeCalls, lostCalls]).toEqual([2, 0, 0]);
      expect(seen.length).toBe(1);
      expect(seen[0] instanceof GPUValidationError).toBe(true);
      expect((seen[0] as GPUError).message).toBe("boom");

      next = { errors: [], lost: { reason: "unknown", message: "gone" } };
      (device as unknown as { drainErrors(): void }).drainErrors();
      const lost = await device.lost;
      expect(lost.reason).toBe("unknown");
      expect(lost.message).toBe("gone");

      (device as unknown as { drainErrors(): void }).drainErrors();
      expect([drainCalls, takeCalls, lostCalls]).toEqual([4, 0, 0]);
    } finally {
      device.removeEventListener("uncapturederror", listener);
      table.drain = originalDrain;
      table.takeUncapturedErrors = originalTake;
      table.lostInfo = originalLost;
    }
  });

  test("WebNativeBufferView style fitter skips redundant style writes", () => {
    const globals = globalThis as { devicePixelRatio?: number };
    const hadDpr = "devicePixelRatio" in globals;
    const previousDpr = globals.devicePixelRatio;
    globals.devicePixelRatio = 2;
    let writes = 0;
    const backing: Record<string, string> = {};
    const style = new Proxy(backing, {
      set(target, prop: string, value: string) {
        writes += 1;
        target[prop] = value;
        return true;
      },
    });
    const canvas: BufferCanvas = {
      width: 8,
      height: 6,
      style,
      getContext: () => null,
    };
    try {
      const refit = createCanvasFitter();
      refit(canvas, "stretch");
      expect(writes).toBe(3);
      refit(canvas, "stretch");
      expect(writes).toBe(3);

      refit(canvas, "contain");
      expect(writes).toBe(6);
      expect(backing.objectFit).toBe("contain");
      refit(canvas, "contain");
      expect(writes).toBe(6);

      refit(canvas, "topLeft");
      expect(writes).toBe(9);
      expect([backing.width, backing.height, backing.objectFit]).toEqual(["4px", "3px", "fill"]);
      refit(canvas, "topLeft");
      expect(writes).toBe(9);

      canvas.width = 16;
      refit(canvas, "topLeft");
      expect(writes).toBe(12);
      expect(backing.width).toBe("8px");

      globals.devicePixelRatio = 1;
      refit(canvas, "topLeft");
      expect(writes).toBe(15);
      expect(backing.width).toBe("16px");
    } finally {
      if (hadDpr) globals.devicePixelRatio = previousDpr;
      else delete globals.devicePixelRatio;
    }
  });

  test("WgpuCanvasContext.hasSurface reports unattached canvas without invoking nativeSurface", () => {
    const id = WgpuCanvasContext.allocateContextId();
    const table = WgpuCanvasContext as unknown as Record<string, unknown>;
    const originalNativeSurface = table.nativeSurface;
    let nativeSurfaceCalls = 0;
    table.nativeSurface = () => {
      nativeSurfaceCalls += 1;
      return { surface: "0", width: 0, height: 0, scale: 1 };
    };
    try {
      expect(WgpuCanvasContext.hasSurface(id)).toBe(false);
      expect(nativeSurfaceCalls).toBe(0);
    } finally {
      table.nativeSurface = originalNativeSurface;
      WgpuCanvasContext.destroyContext(id);
    }
  });

  test("wrapCanvasTexture stores primitive dimensions without descriptor allocation", async () => {
    const device = await requestDevice();
    const texture = wrapCanvasTexture(device as never, 999_999, 64, 32, "bgra8unorm", 0x10, []);
    expect(texture.width).toBe(64);
    expect(texture.height).toBe(32);
    expect(texture.depthOrArrayLayers).toBe(1);
    expect(texture.mipLevelCount).toBe(1);
    expect(texture.sampleCount).toBe(1);
    expect(texture.dimension).toBe("2d");
    expect(texture.format).toBe("bgra8unorm");
    expect(texture.usage).toBe(0x10);
    expect(texture.label).toBe("");
  });

  test("batched FinalizationRegistry releases flush once per microtask through Wgpu.releaseMany", async () => {
    const table = Wgpu as unknown as Record<string, unknown>;
    const originalReleaseMany = table.releaseMany;
    const batches: number[][] = [];
    table.releaseMany = (ids: number[]) => {
      batches.push(ids);
    };
    try {
      enqueueRelease(101);
      enqueueRelease(102);
      enqueueRelease(103);
      expect(batches).toEqual([]);
      await Promise.resolve();
      expect(batches).toEqual([[101, 102, 103]]);

      enqueueRelease(104);
      expect(batches.length).toBe(1);
      await Promise.resolve();
      expect(batches).toEqual([[101, 102, 103], [104]]);
    } finally {
      table.releaseMany = originalReleaseMany;
    }
  });
});
