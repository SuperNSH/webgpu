import { describe, expect, open, test } from "nsh/test";
import { createNativeBuffer, createNativeBufferFromPointer, type NativeBuffer } from "nsh-webgpu";
import { Probe } from "headless/native";

async function device(): Promise<GPUDevice> {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  return adapter.requestDevice();
}

describe("native buffer references", () => {
  test("shared texture memory over a released memory buffer keeps its pixels", async () => {
    const d = await device();
    const buffer = createNativeBuffer(2, 1) as NativeBuffer & { plane(index?: number): Uint8Array };
    const memory = d.importSharedTextureMemory({ source: buffer });
    buffer.release();
    const texture = memory.createTexture();
    memory.beginAccess(texture, true);
    expect(memory.endAccess(texture)).toEqual({ initialized: true, fences: [] });
    expect(() => d.importSharedTextureMemory({ source: buffer })).toThrow("released");
    memory.destroy();
  });

  test("shared texture memory holds one reference from import to destroy()", async () => {
    if (!Probe.hasPixelBuffers()) return;
    const d = await device();
    const pointer = Probe.pixelBuffer();
    const base = Probe.retainCount(pointer);
    const held = () => Probe.retainCount(pointer) - base;
    const buffer = createNativeBufferFromPointer(BigInt(pointer));
    expect(held()).toBe(1);
    const memory = d.importSharedTextureMemory({ source: buffer });
    expect(held()).toBe(2);
    buffer.release();
    buffer.release();
    expect(held()).toBe(1);
    expect(() => buffer.handle).toThrow("released");
    expect(() => d.importSharedTextureMemory({ source: buffer })).toThrow("released");
    expect(() => d.importExternalTexture({ source: buffer as never })).toThrow("released");
    memory.createTexture();
    memory.createTexture();
    expect(held()).toBe(1);
    memory.destroy();
    memory.destroy();
    expect(held()).toBe(0);
    Probe.releasePixelBuffer(pointer);
  });

  test("a wide-gamut colorSpace is refused and leaves no reference behind", () => {
    if (!Probe.hasPixelBuffers()) return;
    const pointer = Probe.pixelBuffer();
    const base = Probe.retainCount(pointer);
    expect(() => createNativeBufferFromPointer(BigInt(pointer), { colorSpace: { primaries: "display-p3" } })).toThrow(
      "ERR_WEBGPU_UNSUPPORTED",
    );
    expect(Probe.retainCount(pointer)).toBe(base);
    Probe.releasePixelBuffer(pointer);
  });

  test("NativeBufferView holds a presented frame until it is drawn, replaced or unmounted", async () => {
    if (!Probe.hasPixelBuffers()) return;
    const app = await open("./native-buffer.app.tsx", { platform: "macos" });
    const drawn = async () => {
      for (let i = 0; i < 400; i++) {
        await app.press("id:count");
        if (app.texts().includes("now: 0 0")) return;
        await app.wait(50);
      }
      throw new Error(`the view still holds a frame: ${app.texts().join(" | ")}`);
    };
    await app.press("id:first");
    expect(app.texts()).toContain("held: 1 0");
    await app.press("id:replace");
    expect(app.texts()).toContain("held: 0 1");
    await drawn();
    await app.press("id:lone");
    await app.waitFor("text:lone: drawn", { timeout: 20_000 });
    await app.press("id:unmount");
    expect(app.texts()).toContain("unmounted");
    await app.press("id:count");
    expect(app.texts()).toContain("now: 0 0");
    expect(app.texts()).toContain("errors: none");
  });
});
