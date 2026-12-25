import { describe, expect, test } from "nsh/test";
import { WgpuComputePassEncoder, WgpuQueue, WgpuRenderPassEncoder } from "nsh-webgpu/native";
import { GPUBufferUsage, GPUMapMode, GPUShaderStage, GPUTextureUsage } from "nsh-webgpu";
import { BATCH, CommandBatch, indexFormatCode, OP, opt } from "../../tsx/internal/batch";

async function device(): Promise<GPUDevice> {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("No adapter");
  return adapter.requestDevice();
}

async function readBack(d: GPUDevice, buffer: GPUBuffer, size: number): Promise<Uint8Array> {
  const read = d.createBuffer({ size, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  const encoder = d.createCommandEncoder();
  encoder.copyBufferToBuffer(buffer, 0, read, 0, size);
  d.queue.submit([encoder.finish()]);
  await read.mapAsync(GPUMapMode.READ);
  const bytes = new Uint8Array(read.getMappedRange().slice(0));
  read.unmap();
  return bytes;
}

async function readTexture(d: GPUDevice, texture: GPUTexture, width: number, height: number): Promise<number[]> {
  const bytesPerRow = 256;
  const out = d.createBuffer({ size: bytesPerRow * height, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ });
  const encoder = d.createCommandEncoder();
  encoder.copyTextureToBuffer({ texture }, { buffer: out, bytesPerRow }, [width, height]);
  d.queue.submit([encoder.finish()]);
  await out.mapAsync(GPUMapMode.READ);
  const mapped = new Uint8Array(out.getMappedRange());
  const data: number[] = [];
  for (let y = 0; y < height; y++) data.push(...mapped.subarray(y * bytesPerRow, y * bytesPerRow + width * 4));
  out.unmap();
  return data;
}

function errorOf(fn: () => unknown): string {
  try {
    fn();
    return "ok";
  } catch (e) {
    return `${(e as Error).name}: ${(e as Error).message}`;
  }
}

function expectWords(actual: Float64Array, expected: number[]): void {
  expect(actual.length).toBe(expected.length);
  for (let i = 0; i < expected.length; i++) {
    if (Number.isNaN(expected[i])) {
      expect(Number.isNaN(actual[i])).toBe(true);
    } else {
      expect(actual[i]).toBe(expected[i]);
    }
  }
}

const FULLSCREEN_WGSL = `
@vertex fn vs(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
  let pos = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
  return vec4f(pos[v], 0.0, 1.0);
}
@fragment fn fs() -> @location(0) vec4f {
  return vec4f(0.0, 1.0, 0.0, 1.0);
}`;

const BUMP_WGSL = `
@group(0) @binding(0) var<uniform> value: u32;
@group(0) @binding(1) var<storage, read_write> out: u32;
@compute @workgroup_size(1) fn main() {
  out = value;
}`;

describe("CommandBatch flat Float64Array storage", () => {
  test("push1 through push7, opt, offsets and indexFormatCode preserve exact words", () => {
    const batch = new CommandBatch();
    batch.push1(1);
    batch.push2(OP.setPipeline, 2);
    batch.push3(OP.drawIndirect, 3, 4);
    batch.push4(OP.dispatchWorkgroups, 5, opt(undefined), opt(null));
    batch.push5(OP.draw, 6, opt(2), opt(0), opt(undefined));
    batch.push6(OP.drawIndexed, 7, opt(1), opt(0), opt(-3), opt(4));
    batch.push7(OP.setViewport, 0, 1, 2, 3, 0.25, 0.75);
    batch.offsets(new Uint32Array([99, 256, 512, 88]).subarray(1, 3));
    batch.offsets([]);
    expect(batch.len).toBe(32);
    const taken = batch.take();
    expect(batch.len).toBe(0);
    expect(taken instanceof Float64Array).toBe(true);
    expect(taken.byteLength).toBe(32 * 8);
    expectWords(taken, [
      1,
      OP.setPipeline,
      2,
      OP.drawIndirect,
      3,
      4,
      OP.dispatchWorkgroups,
      5,
      Number.NaN,
      Number.NaN,
      OP.draw,
      6,
      2,
      0,
      Number.NaN,
      OP.drawIndexed,
      7,
      1,
      0,
      -3,
      4,
      OP.setViewport,
      0,
      1,
      2,
      3,
      0.25,
      0.75,
      2,
      256,
      512,
      0,
    ]);
    expect(indexFormatCode("uint16")).toBe(0);
    expect(indexFormatCode("uint32")).toBe(1);
    expect(errorOf(() => indexFormatCode("uint8"))).toBe(
      'TypeError: GPUIndexFormat: unknown variant `uint8`, expected one of ["uint16", "uint32"]',
    );
  });

  test("grows across multiple doublings beyond 64 words and resets cleanly across passes", () => {
    const batch = new CommandBatch();
    const expected: number[] = [];
    for (let i = 0; i < 120; i++) {
      batch.push5(OP.draw, 3, i + 1, 0, i);
      expected.push(OP.draw, 3, i + 1, 0, i);
    }
    expect(batch.len).toBe(600);
    const first = batch.take();
    expect(batch.len).toBe(0);
    expect(first.length).toBe(600);
    expect(first.buffer.byteLength).toBe(1024 * 8);
    expectWords(first, expected);

    batch.push2(OP.setStencilReference, 7);
    const second = batch.take();
    expect(batch.len).toBe(0);
    expect(Array.from(second)).toEqual([OP.setStencilReference, 7]);

    const empty = batch.take();
    expect(batch.len).toBe(0);
    expect(empty.length).toBe(0);

    const fresh = new CommandBatch();
    const bigOffsets = new Uint32Array(200);
    for (let i = 0; i < bigOffsets.length; i++) bigOffsets[i] = i * 4;
    fresh.offsets(bigOffsets);
    expect(fresh.len).toBe(201);
    const third = fresh.take();
    expect(fresh.len).toBe(0);
    expect(third.length).toBe(201);
    expect(third.buffer.byteLength).toBe(256 * 8);
    expectWords(third, [200, ...Array.from(bigOffsets)]);
  });
});

describe("batched pass encoders and GPUQueue.submit", () => {
  test("render pass with >100 commands flushes one trimmed subarray and renders accurately", async () => {
    const d = await device();
    const module = d.createShaderModule({ code: FULLSCREEN_WGSL });
    const pipeline = d.createRenderPipeline({
      layout: "auto",
      vertex: { module },
      fragment: { module, targets: [{ format: "rgba8unorm" }] },
    });
    const indexBuffer = d.createBuffer({ size: 16, usage: GPUBufferUsage.INDEX | GPUBufferUsage.COPY_DST });
    d.queue.writeBuffer(indexBuffer, 0, new Uint16Array([0, 1, 2, 0]));
    const target = d.createTexture({
      size: [8, 8],
      format: "rgba8unorm",
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
    });
    const captured: { name: string; len: number; cap: number }[] = [];
    const table = WgpuRenderPassEncoder as unknown as Record<string, unknown>;
    const origEncodeAndEnd = table.encodeAndEnd as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    table.encodeAndEnd = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      const view = commands as Float64Array;
      captured.push({ name: "encodeAndEnd", len: view.length, cap: view.buffer.byteLength / 8 });
      return origEncodeAndEnd(pass, commands);
    };
    try {
      const encoder = d.createCommandEncoder();
      for (let p = 0; p < 2; p++) {
        const pass = encoder.beginRenderPass({
          colorAttachments: [{ view: target.createView(), clearValue: [0, 0, 0, 1], loadOp: "clear", storeOp: "store" }],
        });
        pass.setPipeline(pipeline);
        pass.setIndexBuffer(indexBuffer, "uint16");
        pass.setVertexBuffer(0, null);
        pass.setViewport(0, 0, 8, 8, 0, 1);
        pass.setScissorRect(0, 0, 8, 8);
        pass.setStencilReference(0);
        const count = p === 0 ? 110 : 3;
        for (let i = 0; i < count; i++) {
          if (i % 2 === 0) pass.draw(3);
          else pass.drawIndexed(3, 1, 0, 0, 0);
        }
        const expectedWords = 2 + 5 + 5 + 7 + 5 + 2 + Math.ceil(count / 2) * 5 + Math.floor(count / 2) * 6;
        expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(expectedWords);
        pass.end();
        expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      }
      d.queue.submit([encoder.finish()]);
    } finally {
      table.encodeAndEnd = origEncodeAndEnd;
    }
    expect(captured.length).toBe(2);
    expect(captured[0].len).toBe(631);
    expect(captured[0].cap).toBe(1024);
    expect(captured[1].len).toBe(42);
    const pixels = await readTexture(d, target, 8, 8);
    expect(pixels.slice(0, 4)).toEqual([0, 255, 0, 255]);
  });

  test("compute pass with >100 commands flushes one trimmed subarray and writes expected value", async () => {
    const d = await device();
    const uniforms = d.createBuffer({ size: 512, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    d.queue.writeBuffer(uniforms, 0, new Uint32Array([7]));
    d.queue.writeBuffer(uniforms, 256, new Uint32Array([99]));
    const out = d.createBuffer({ size: 4, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
    const layout = d.createBindGroupLayout({
      entries: [
        { binding: 0, visibility: GPUShaderStage.COMPUTE, buffer: { type: "uniform", hasDynamicOffset: true } },
        { binding: 1, visibility: GPUShaderStage.COMPUTE, buffer: { type: "storage" } },
      ],
    });
    const pipeline = d.createComputePipeline({
      layout: d.createPipelineLayout({ bindGroupLayouts: [layout] }),
      compute: { module: d.createShaderModule({ code: BUMP_WGSL }) },
    });
    const group = d.createBindGroup({
      layout,
      entries: [
        { binding: 0, resource: { buffer: uniforms, size: 4 } },
        { binding: 1, resource: { buffer: out } },
      ],
    });
    const captured: { len: number; cap: number }[] = [];
    const table = WgpuComputePassEncoder as unknown as Record<string, unknown>;
    const origEncodeAndEnd = table.encodeAndEnd as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    table.encodeAndEnd = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      const view = commands as Float64Array;
      captured.push({ len: view.length, cap: view.buffer.byteLength / 8 });
      return origEncodeAndEnd(pass, commands);
    };
    try {
      const encoder = d.createCommandEncoder();
      const pass = encoder.beginComputePass();
      pass.setPipeline(pipeline);
      for (let i = 0; i < 60; i++) {
        pass.setBindGroup(0, group, [i === 59 ? 256 : 0]);
        pass.dispatchWorkgroups(1);
      }
      expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(542);
      pass.end();
      expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      d.queue.submit([encoder.finish()]);
    } finally {
      table.encodeAndEnd = origEncodeAndEnd;
    }
    expect(captured).toEqual([{ len: 542, cap: 1024 }]);
    expect(new Uint32Array((await readBack(d, out, 4)).buffer)[0]).toBe(99);
  });

  test("submit accepts arrays, Sets and generators and rejects invalid entries", async () => {
    const d = await device();
    const out = d.createBuffer({ size: 16, usage: GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST });
    const makeWrite = (offset: number, value: number): GPUCommandBuffer => {
      const src = d.createBuffer({ size: 4, usage: GPUBufferUsage.COPY_SRC | GPUBufferUsage.COPY_DST });
      d.queue.writeBuffer(src, 0, new Uint32Array([value]));
      const enc = d.createCommandEncoder();
      enc.copyBufferToBuffer(src, 0, out, offset, 4);
      return enc.finish();
    };
    const submitted: number[][] = [];
    const table = WgpuQueue as unknown as Record<string, unknown>;
    const origSubmit = table.submit as (dev: number, ids: number[]) => unknown;
    table.submit = (dev: number, ids: number[]) => {
      submitted.push(ids);
      return origSubmit(dev, ids);
    };
    try {
      d.queue.submit([makeWrite(0, 11), makeWrite(4, 22)]);
      d.queue.submit(new Set([makeWrite(8, 33)]));
      d.queue.submit(
        (function* () {
          yield makeWrite(12, 44);
        })(),
      );
      expect(errorOf(() => d.queue.submit([{} as unknown as GPUCommandBuffer]))).toBe(
        "TypeError: Expected a GPUCommandBuffer, got [object Object]",
      );
      expect(errorOf(() => d.queue.submit(new Array<GPUCommandBuffer>(1)))).toBe(
        "TypeError: Expected a GPUCommandBuffer, got undefined",
      );
      expect(errorOf(() => d.queue.submit(new Set([undefined as unknown as GPUCommandBuffer])))).toBe(
        "TypeError: Expected a GPUCommandBuffer, got undefined",
      );
    } finally {
      table.submit = origSubmit;
    }
    expect(submitted.map((ids) => ids.length)).toEqual([2, 1, 1]);
    expect(Array.from(new Uint32Array((await readBack(d, out, 16)).buffer))).toEqual([11, 22, 33, 44]);
  });

  test("render and compute passes reject wrong handle kinds once before and after end()", async () => {
    const d = await device();
    const target = d.createTexture({ size: [4, 4], format: "rgba8unorm", usage: GPUTextureUsage.RENDER_ATTACHMENT });
    const buffer = d.createBuffer({ size: 64, usage: GPUBufferUsage.INDEX | GPUBufferUsage.INDIRECT });
    const encoder = d.createCommandEncoder();
    const renderPass = encoder.beginRenderPass({
      colorAttachments: [{ view: target.createView(), loadOp: "clear", storeOp: "store" }],
    });
    for (const stage of ["open", "ended"] as const) {
      expect(errorOf(() => renderPass.setPipeline(buffer as unknown as GPURenderPipeline))).toMatch(
        /^TypeError: object \d+ is not a RenderPipelineEntry$/,
      );
      expect(errorOf(() => renderPass.drawIndirect(target as unknown as GPUBuffer, -1))).toMatch(
        /^TypeError: object \d+ is not a BufferEntry$/,
      );
      expect(errorOf(() => renderPass.drawIndexedIndirect(target as unknown as GPUBuffer, 0))).toMatch(
        /^TypeError: object \d+ is not a BufferEntry$/,
      );
      expect(errorOf(() => renderPass.setBindGroup(0, buffer as unknown as GPUBindGroup))).toMatch(
        /^TypeError: object \d+ is not a BindGroupEntry$/,
      );
      expect(errorOf(() => renderPass.setIndexBuffer(target as unknown as GPUBuffer, "uint16"))).toMatch(
        /^TypeError: object \d+ is not a BufferEntry$/,
      );
      expect(errorOf(() => renderPass.setVertexBuffer(0, target as unknown as GPUBuffer))).toMatch(
        /^TypeError: object \d+ is not a BufferEntry$/,
      );
      if (stage === "open") {
        expect(errorOf(() => renderPass.setBindGroup(0, null))).toBe("ok");
        expect(errorOf(() => renderPass.setVertexBuffer(0, null))).toBe("ok");
        expect(errorOf(() => renderPass.setIndexBuffer(buffer, "uint8" as GPUIndexFormat))).toBe(
          'TypeError: GPUIndexFormat: unknown variant `uint8`, expected one of ["uint16", "uint32"]',
        );
        renderPass.end();
      }
    }
    d.pushErrorScope("validation");
    renderPass.draw(3);
    renderPass.drawIndexed(3);
    renderPass.setViewport(0, 0, 4, 4, 0, 1);
    renderPass.setScissorRect(0, 0, 4, 4);
    expect((await d.popErrorScope())?.message ?? "").toMatch(/the render pass has ended/);

    const computeEncoder = d.createCommandEncoder();
    const computePass = computeEncoder.beginComputePass();
    for (const stage of ["open", "ended"] as const) {
      expect(errorOf(() => computePass.setPipeline(buffer as unknown as GPUComputePipeline))).toMatch(
        /^TypeError: object \d+ is not a ComputePipelineEntry$/,
      );
      expect(errorOf(() => computePass.dispatchWorkgroupsIndirect(target as unknown as GPUBuffer, -1))).toMatch(
        /^TypeError: object \d+ is not a BufferEntry$/,
      );
      expect(errorOf(() => computePass.setBindGroup(0, buffer as unknown as GPUBindGroup))).toMatch(
        /^TypeError: object \d+ is not a BindGroupEntry$/,
      );
      if (stage === "open") {
        expect(errorOf(() => computePass.setBindGroup(0, null))).toBe("ok");
        computePass.end();
      }
    }
    d.pushErrorScope("validation");
    computePass.dispatchWorkgroups(1);
    expect((await d.popErrorScope())?.message ?? "").toMatch(/the compute pass has ended/);
  });
});
