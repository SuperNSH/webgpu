import "nsh-webgpu";
import { describe, expect, test } from "nsh/test";

describe("GPUAdapterInfo", () => {
  test("reports backend, type, vkDriverVersion, and cloned memoryHeaps", async () => {
    const adapter = (await navigator.gpu.requestAdapter())!;
    const info = adapter.info;
    expect(typeof info.backend).toBe("string");
    expect(["null", "WebGPU", "D3D12", "metal", "vulkan", "openGL", "openGLES"]).toContain(info.backend!);
    expect(typeof info.type).toBe("string");
    expect(["discrete GPU", "integrated GPU", "CPU", "unknown"]).toContain(info.type!);
    expect(Array.isArray(info.memoryHeaps)).toBe(true);
    if (info.backend === "vulkan") {
      expect(typeof info.vkDriverVersion).toBe("number");
      expect(info.memoryHeaps!.length).toBeGreaterThan(0);
    } else {
      expect(info.vkDriverVersion).toBeNull();
    }
    for (const heap of info.memoryHeaps!) {
      expect(heap.size).toBeGreaterThan(0);
      expect(Number.isInteger(heap.properties)).toBe(true);
    }
    expect(info.memoryHeaps !== info.memoryHeaps).toBe(true);
    const first = info.memoryHeaps!;
    const second = info.memoryHeaps!;
    if (first.length > 0) {
      expect(first[0] !== second[0]).toBe(true);
    }
    first.push({ size: 1, properties: 1 });
    expect(info.memoryHeaps!.length).toBe(second.length);
    const json = JSON.parse(JSON.stringify(info)) as Record<string, unknown>;
    expect(json.backend).toBe(info.backend);
    expect(json.type).toBe(info.type);
    expect(json.vkDriverVersion).toBe(info.vkDriverVersion);
    expect(json.memoryHeaps).toEqual(info.memoryHeaps);
  });

  test("device.adapterInfo matches adapter.info before and after destroy", async () => {
    const adapter = (await navigator.gpu.requestAdapter())!;
    const device = await adapter.requestDevice();
    const describe = (info: GPUAdapterInfo) => ({
      vendor: info.vendor,
      architecture: info.architecture,
      device: info.device,
      description: info.description,
      subgroupMinSize: info.subgroupMinSize,
      subgroupMaxSize: info.subgroupMaxSize,
      isFallbackAdapter: info.isFallbackAdapter,
      backend: info.backend,
      type: info.type,
      vkDriverVersion: info.vkDriverVersion,
      memoryHeaps: info.memoryHeaps!.map((heap) => ({
        size: heap.size,
        properties: heap.properties,
      })),
    });
    const fromAdapter = describe(adapter.info);
    expect(describe(device.adapterInfo)).toEqual(fromAdapter);
    device.destroy();
    expect(describe(device.adapterInfo)).toEqual(fromAdapter);
  });
});

describe("architecture", () => {
  test("names the GPU family on Metal and is empty elsewhere", async () => {
    const adapter = (await navigator.gpu.requestAdapter())!;
    if (adapter.info.backend === "metal") expect(adapter.info.architecture).toMatch(/^(apple-\d+|mac-2)$/);
    else expect(adapter.info.architecture).toBe("");
  });
});
