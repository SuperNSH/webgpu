import { describe, expect, test } from "nsh/test";
import { getGpuMemory, type GpuMemory } from "nsh-webgpu";

describe("getGpuMemory", () => {
  test("counts live buffers and textures and zeroes them on destroy", async () => {
    const adapter = (await navigator.gpu.requestAdapter())!;
    const device = await adapter.requestDevice();
    const before = getGpuMemory(device) as GpuMemory;
    expect(before).not.toBeNull();

    const texture = device.createTexture({
      size: [256, 256],
      format: "rgba8unorm",
      usage: GPUTextureUsage.RENDER_ATTACHMENT,
    });
    const multisampled = device.createTexture({
      size: [64, 64],
      format: "rgba8unorm",
      sampleCount: 4,
      usage: GPUTextureUsage.RENDER_ATTACHMENT,
    });
    const depth = device.createTexture({
      size: [64, 64],
      format: "depth32float",
      usage: GPUTextureUsage.RENDER_ATTACHMENT,
    });
    const buffer = device.createBuffer({
      size: 4096,
      usage: GPUBufferUsage.COPY_DST,
    });

    const during = getGpuMemory(device) as GpuMemory;
    const plainBytes = 256 * 256 * 4;
    const msaaBytes = 64 * 64 * 4 * 4;
    const depthBytes = 64 * 64 * 4;
    expect(during.textures - before.textures).toBe(plainBytes + msaaBytes + depthBytes);
    expect(during.msaaTextures - before.msaaTextures).toBe(msaaBytes);
    expect(during.depthStencilTextures - before.depthStencilTextures).toBe(depthBytes);
    expect(during.buffers - before.buffers).toBeGreaterThanOrEqual(4096);
    expect(during.allocated).toBeGreaterThanOrEqual(during.used);
    if (adapter.info.backend === "metal") {
      expect(during.allocated).toBeGreaterThan(0);
      expect(during.used).toBe(during.allocated);
    } else if (adapter.info.backend !== "vulkan" && adapter.info.backend !== "D3D12") {
      expect(during.allocated).toBe(0);
      expect(during.used).toBe(0);
    }

    texture.destroy();
    multisampled.destroy();
    depth.destroy();
    buffer.destroy();
    const after = getGpuMemory(device) as GpuMemory;
    expect(after.textures).toBe(before.textures);
    expect(after.msaaTextures).toBe(before.msaaTextures);
    expect(after.depthStencilTextures).toBe(before.depthStencilTextures);
    expect(after.buffers).toBe(before.buffers);

    device.destroy();
    const destroyed = getGpuMemory(device) as GpuMemory;
    expect(destroyed.textures).toBe(0);
    expect(destroyed.msaaTextures).toBe(0);
    expect(destroyed.depthStencilTextures).toBe(0);
    expect(destroyed.buffers).toBe(0);
  });

  test("throws TypeError for anything but a device", () => {
    expect(() => getGpuMemory({} as GPUDevice)).toThrow(TypeError);
  });
});
