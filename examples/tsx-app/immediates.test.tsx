import { describe, expect, test } from "nsh/test";
import { GPUBufferUsage, GPUMapMode, GPUTextureUsage, type GPUDevice } from "nsh-webgpu";

async function device(): Promise<GPUDevice | null> {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  const device = (await adapter.requestDevice()) as unknown as GPUDevice;
  return device.limits.maxImmediateSize > 0 ? device : null;
}

async function words(d: GPUDevice, source: GPUBuffer, size: number): Promise<number[]> {
  const read = d.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  const encoder = d.createCommandEncoder();
  encoder.copyBufferToBuffer(source, 0, read, 0, size);
  d.queue.submit([encoder.finish()]);
  await read.mapAsync(GPUMapMode.READ);
  const out = Array.from(new Uint32Array(read.getMappedRange()));
  read.unmap();
  return out;
}

describe("immediates", () => {
  test("a compute pass reads what setImmediates wrote", async () => {
    const d = await device();
    if (!d) return;
    expect(d.limits.maxImmediateSize >= 64).toBe(true);
    const out = d.createBuffer({ size: 16, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
    const module = d.createShaderModule({
      code: `var<immediate> value: vec4u;
        @group(0) @binding(0) var<storage, read_write> o: vec4u;
        @compute @workgroup_size(1) fn main() { o = value; }`,
    });
    d.pushErrorScope("validation");
    const pipeline = d.createComputePipeline({ layout: "auto", compute: { module, entryPoint: "main" } });
    const group = d.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: [{ binding: 0, resource: { buffer: out } }],
    });
    const encoder = d.createCommandEncoder();
    const pass = encoder.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, group);
    pass.setImmediates(0, new Uint32Array([9, 1, 2, 3, 4]), 1, 4);
    pass.dispatchWorkgroups(1);
    pass.end();
    d.queue.submit([encoder.finish()]);
    expect(await d.popErrorScope()).toBe(null);
    expect(await words(d, out, 16)).toEqual([1, 2, 3, 4]);
  });

  test("render passes and bundles draw with their immediates", async () => {
    const d = await device();
    if (!d) return;
    const module = d.createShaderModule({
      code: `var<immediate> color: vec4f;
        @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
          let p = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
          return vec4f(p[i], 0, 1);
        }
        @fragment fn fs() -> @location(0) vec4f { return color; }`,
    });
    d.pushErrorScope("validation");
    const pipeline = d.createRenderPipeline({
      layout: d.createPipelineLayout({ bindGroupLayouts: [], immediateSize: 16 }),
      vertex: { module, entryPoint: "vs" },
      fragment: { module, entryPoint: "fs", targets: [{ format: "rgba8unorm" }] },
    });
    const target = d.createTexture({
      size: [64, 1],
      format: "rgba8unorm",
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
    });
    const read = d.createBuffer({ size: 256, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
    const bundleEncoder = d.createRenderBundleEncoder({ colorFormats: ["rgba8unorm"] });
    bundleEncoder.setPipeline(pipeline);
    bundleEncoder.setImmediates(0, new Float32Array([0, 1, 0, 1]));
    bundleEncoder.draw(3);
    const bundle = bundleEncoder.finish();
    const pixel = async (record: (pass: GPURenderPassEncoder) => void): Promise<number[]> => {
      const encoder = d.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [{ view: target.createView(), loadOp: "clear", storeOp: "store" }],
      });
      record(pass);
      pass.end();
      encoder.copyTextureToBuffer({ texture: target }, { buffer: read, bytesPerRow: 256 }, [64, 1]);
      d.queue.submit([encoder.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const out = Array.from(new Uint8Array(read.getMappedRange()).slice(0, 4));
      read.unmap();
      return out;
    };
    expect(
      await pixel((pass) => {
        pass.setPipeline(pipeline);
        pass.setImmediates(0, new Float32Array([1, 0, 0, 1]));
        pass.draw(3);
      }),
    ).toEqual([255, 0, 0, 255]);
    expect(await pixel((pass) => pass.executeBundles([bundle]))).toEqual([0, 255, 0, 255]);
    expect(await d.popErrorScope()).toBe(null);
  });
});
