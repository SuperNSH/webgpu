import { describe, expect, test } from "nsh/test";
import { WgpuComputePassEncoder, WgpuQueue, WgpuRenderPassEncoder } from "nsh-webgpu/native";
import { GPUBufferUsage, GPUMapMode, GPUShaderStage, GPUTextureUsage } from "nsh-webgpu";
import {
  BATCH,
  batchBindGroupIterable,
  type BindGroupState,
  CommandBatch,
  FLAG,
  indexFormatCode,
  OP,
  u64Hi,
  u64Lo,
} from "../../tsx/internal/batch";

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

function expectWords(actual: Uint32Array, expected: number[]): void {
  expect(Array.from(actual)).toEqual(expected);
}

function f32Word(value: number): number {
  return new Uint32Array(new Float32Array([value]).buffer)[0];
}

function f64Words(value: number): [number, number] {
  const words = new Uint32Array(new Float64Array([value]).buffer);
  return [words[0], words[1]];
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

describe("CommandBatch flat Uint32Array storage", () => {
  test("push1 through push7, draw/dispatch flags, viewport, blend constant, offsets and indexFormatCode preserve exact words", () => {
    const batch = new CommandBatch();
    const bigOffset = 4_294_967_296 + 4;
    batch.push1(1);
    batch.push2(OP.setPipeline, 2);
    batch.push3(OP.setBindGroup, 0, 0);
    batch.push4(OP.drawIndirect, 3, u64Lo(4), u64Hi(4));
    batch.push5(OP.setScissorRect, 0, 1, 2, 3);
    batch.push6(OP.setIndexBuffer | FLAG.isUint32 | FLAG.hasSize, 7, u64Lo(bigOffset), u64Hi(bigOffset), 16, 0);
    batch.push7(OP.setVertexBuffer | FLAG.hasBuffer | FLAG.hasSize, 0, 8, 0, 0, 32, 0);
    batch.pushDraw(6, 2, 0, undefined);
    batch.pushDrawIndexed(7, 1, 0, -3, 4);
    batch.pushDispatch(5, undefined, 9);
    batch.pushViewport(OP.setViewport, 0, 1, 2, 3, 0.25, 0.75);
    batch.pushBlendConstant(OP.setBlendConstant, 0.25, 0.5, 0.75, 1);
    batch.offsets(new Uint32Array([99, 256, 512, 88]).subarray(1, 3));
    batch.offsets([]);
    expect(batch.len).toBe(61);
    const taken = batch.take();
    expect(batch.len).toBe(0);
    expect(taken instanceof Uint32Array).toBe(true);
    expect(taken.byteLength).toBe(61 * 4);
    expectWords(taken, [
      1,
      OP.setPipeline,
      2,
      OP.setBindGroup,
      0,
      0,
      OP.drawIndirect,
      3,
      4,
      0,
      OP.setScissorRect,
      0,
      1,
      2,
      3,
      OP.setIndexBuffer | FLAG.isUint32 | FLAG.hasSize,
      7,
      4,
      1,
      16,
      0,
      OP.setVertexBuffer | FLAG.hasBuffer | FLAG.hasSize,
      0,
      8,
      0,
      0,
      32,
      0,
      OP.draw | FLAG.hasInstanceCount | FLAG.hasFirstVertex,
      6,
      2,
      0,
      OP.drawIndexed |
        FLAG.hasInstanceCount |
        FLAG.hasFirstIndex |
        FLAG.hasBaseVertex |
        FLAG.hasIndexedFirstInstance,
      7,
      1,
      0,
      (-3) >>> 0,
      4,
      OP.dispatchWorkgroups | FLAG.hasZ,
      5,
      9,
      OP.setViewport,
      f32Word(0),
      f32Word(1),
      f32Word(2),
      f32Word(3),
      f32Word(0.25),
      f32Word(0.75),
      OP.setBlendConstant,
      ...f64Words(0.25),
      ...f64Words(0.5),
      ...f64Words(0.75),
      ...f64Words(1),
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

  test("preserves u32::MAX, i32::MIN, -1, u64 > 2^32, f32 and f64 at odd and even word offsets", () => {
    const batch = new CommandBatch();
    batch.pushBlendConstant(OP.setBlendConstant, 0.125, 0.25, 0.5, 0.75);
    batch.pushBlendConstant(OP.setBlendConstant, -1.5, 0.375, 0.625, 1);
    batch.pushDraw(0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff);
    batch.pushDrawIndexed(3, 0xffffffff, 0, -2147483648, 0xffffffff);
    batch.pushDrawIndexed(3, undefined, undefined, -1, undefined);
    batch.pushIndirect(OP.drawIndirect, 9, 4_294_967_296 + 8);
    batch.pushIndirect(OP.drawIndirect, 9, Number.MAX_SAFE_INTEGER);
    batch.pushViewport(OP.setViewport, 0.25, 0.5, 8.5, 4.25, 0.1, 0.9);
    const taken = batch.take();
    expect(taken instanceof Uint32Array).toBe(true);
    expect(taken.byteLength).toBe(taken.length * 4);
    expectWords(taken, [
      OP.setBlendConstant,
      ...f64Words(0.125),
      ...f64Words(0.25),
      ...f64Words(0.5),
      ...f64Words(0.75),
      OP.setBlendConstant,
      ...f64Words(-1.5),
      ...f64Words(0.375),
      ...f64Words(0.625),
      ...f64Words(1),
      OP.draw | FLAG.hasInstanceCount | FLAG.hasFirstVertex | FLAG.hasFirstInstance,
      0xffffffff,
      0xffffffff,
      0xffffffff,
      0xffffffff,
      OP.drawIndexed |
        FLAG.hasInstanceCount |
        FLAG.hasFirstIndex |
        FLAG.hasBaseVertex |
        FLAG.hasIndexedFirstInstance,
      3,
      0xffffffff,
      0,
      0x80000000,
      0xffffffff,
      OP.drawIndexed | FLAG.hasBaseVertex,
      3,
      0xffffffff,
      OP.drawIndirect,
      9,
      8,
      1,
      OP.drawIndirect,
      9,
      0xffffffff,
      0x001fffff,
      OP.setViewport,
      f32Word(0.25),
      f32Word(0.5),
      f32Word(8.5),
      f32Word(4.25),
      f32Word(0.1),
      f32Word(0.9),
    ]);
    batch.recycle();
  });

  test("grows across multiple doublings beyond 64 words and resets cleanly across passes", () => {
    const batch = new CommandBatch();
    const expected: number[] = [];
    const drawHeader = OP.draw | FLAG.hasInstanceCount | FLAG.hasFirstVertex | FLAG.hasFirstInstance;
    for (let i = 0; i < 120; i++) {
      batch.push5(drawHeader, 3, i + 1, 0, i);
      expected.push(drawHeader, 3, i + 1, 0, i);
    }
    expect(batch.len).toBe(600);
    const first = batch.take();
    expect(batch.len).toBe(0);
    expect(first instanceof Uint32Array).toBe(true);
    expect(first.length).toBe(600);
    expect(first.byteLength).toBe(600 * 4);
    expect(first.buffer.byteLength).toBe(1024 * 4);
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
    expect(third.buffer.byteLength).toBe(256 * 4);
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
      const view = commands as Uint32Array;
      expect(view instanceof Uint32Array).toBe(true);
      expect(view.byteLength).toBe(view.length * 4);
      captured.push({ name: "encodeAndEnd", len: view.length, cap: view.buffer.byteLength / 4 });
      return origEncodeAndEnd(pass, commands);
    };
    for (let i = 0; i < 4; i++) new CommandBatch();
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
        const expectedWords = 2 + 4 + 4 + 7 + 5 + 2 + Math.ceil(count / 2) * 2 + Math.floor(count / 2) * 6;
        expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(expectedWords);
        pass.end();
        expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      }
      d.queue.submit([encoder.finish()]);
    } finally {
      table.encodeAndEnd = origEncodeAndEnd;
    }
    expect(captured.length).toBe(2);
    expect(captured[0].len).toBe(464);
    expect(captured[0].cap).toBe(512);
    expect(captured[1].len).toBe(34);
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
      const view = commands as Uint32Array;
      expect(view instanceof Uint32Array).toBe(true);
      expect(view.byteLength).toBe(view.length * 4);
      captured.push({ len: view.length, cap: view.buffer.byteLength / 4 });
      return origEncodeAndEnd(pass, commands);
    };
    for (let i = 0; i < 4; i++) new CommandBatch();
    try {
      const encoder = d.createCommandEncoder();
      const pass = encoder.beginComputePass();
      pass.setPipeline(pipeline);
      for (let i = 0; i < 60; i++) {
        pass.setBindGroup(0, group, [i === 59 ? 256 : 0]);
        pass.dispatchWorkgroups(1);
      }
      expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(132);
      pass.end();
      expect((pass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      d.queue.submit([encoder.finish()]);
    } finally {
      table.encodeAndEnd = origEncodeAndEnd;
    }
    expect(captured.length).toBe(1);
    expect(captured[0].len).toBe(132);
    expect(captured[0].cap).toBe(256);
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

  test("backing pool caps at 4 entries and drops buffers larger than 32768 words", () => {
    const drain: CommandBatch[] = [];
    for (let i = 0; i < 4; i++) drain.push(new CommandBatch());
    drain.length = 0;

    const firstWave: CommandBatch[] = [];
    const firstBuffers = new Set<ArrayBufferLike>();
    for (let i = 0; i < 6; i++) {
      const b = new CommandBatch();
      b.push1(i);
      firstBuffers.add(b.take().buffer);
      firstWave.push(b);
    }
    for (const b of firstWave) {
      b.recycle();
      b.recycle();
    }

    let reused = 0;
    const secondWave: CommandBatch[] = [];
    for (let i = 0; i < 6; i++) {
      const b = new CommandBatch();
      b.push1(i);
      if (firstBuffers.has(b.take().buffer)) reused++;
      secondWave.push(b);
    }
    expect(reused).toBe(4);
    for (const b of secondWave) b.recycle();

    const oversized = new CommandBatch();
    for (let i = 0; i < 32_769; i++) oversized.push1(1);
    const bigBuffer = oversized.take().buffer;
    expect(bigBuffer.byteLength).toBe(65_536 * 4);
    oversized.recycle();

    const after = new CommandBatch();
    after.push1(1);
    const afterBuffer = after.take().buffer;
    expect(afterBuffer).not.toBe(bigBuffer);
    expect(afterBuffer.byteLength).toBeLessThanOrEqual(32_768 * 4);
    after.recycle();
  });

  test("offsetsNone, offsetsSlice, offsetsIterable and batchBindGroupIterable preserve exact words and roll back on error", () => {
    const batch = new CommandBatch();
    batch.offsetsNone();
    batch.offsetsSlice(new Uint32Array([10, 256, 512, 20]), 1, 2);
    expect(batch.offsetsIterable([0, 128, 256])).toBe(3);
    expect(
      batch.offsetsIterable(
        (function* () {
          yield 4;
          yield 8;
        })(),
      ),
    ).toBe(2);
    expect(errorOf(() => batch.offsetsIterable([4, -1]))).toBe(
      "TypeError: dynamicOffsets[1]: -1 is outside [0, 4294967295]",
    );
    expect(
      errorOf(() =>
        batch.offsetsIterable(
          (function* () {
            yield 16;
            yield Number.NaN;
          })(),
        ),
      ),
    ).toBe("TypeError: dynamicOffsets[1]: NaN is not a finite integer");
    const slots: BindGroupState[] = [];
    const marker = batch.len;
    expect(errorOf(() => batchBindGroupIterable(batch, slots, 0, {}, 7, [16, -1]))).toBe(
      "TypeError: dynamicOffsets[1]: -1 is outside [0, 4294967295]",
    );
    expect(batch.len).toBe(marker);
    expect(errorOf(() => batchBindGroupIterable(batch, slots, 0, null, null, [16, -1]))).toBe(
      "TypeError: dynamicOffsets[1]: -1 is outside [0, 4294967295]",
    );
    expect(batch.len).toBe(marker);
    batchBindGroupIterable(batch, slots, 0, {}, 7, [256, 512]);
    batchBindGroupIterable(batch, slots, 0, {}, 7, [256, 512]);
    batchBindGroupIterable(batch, slots, 1, null, null, [128]);
    batchBindGroupIterable(batch, slots, 1, null, null, [128]);
    expectWords(batch.take(), [
      0,
      2,
      256,
      512,
      3,
      0,
      128,
      256,
      2,
      4,
      8,
      OP.setBindGroup | FLAG.hasGroup,
      0,
      7,
      2,
      256,
      512,
      OP.setBindGroup,
      1,
      1,
      128,
    ]);
    batch.recycle();
  });

  test("state elision, offset changes, executeBundles reset, new opcodes and empty end()", async () => {
    const d = await device();
    const module = d.createShaderModule({ code: FULLSCREEN_WGSL });
    const layout = d.createBindGroupLayout({ entries: [] });
    const pipeline = d.createRenderPipeline({
      layout: d.createPipelineLayout({ bindGroupLayouts: [layout] }),
      vertex: { module },
      fragment: { module, targets: [{ format: "rgba8unorm" }] },
    });
    const group = d.createBindGroup({ layout, entries: [] });
    const dynLayout = d.createBindGroupLayout({
      entries: [
        { binding: 0, visibility: GPUShaderStage.FRAGMENT, buffer: { type: "uniform", hasDynamicOffset: true } },
      ],
    });
    const uniforms = d.createBuffer({ size: 512, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    const dynGroup = d.createBindGroup({
      layout: dynLayout,
      entries: [{ binding: 0, resource: { buffer: uniforms, size: 4 } }],
    });
    const vbuf = d.createBuffer({ size: 64, usage: GPUBufferUsage.VERTEX | GPUBufferUsage.INDEX });
    const target = d.createTexture({
      size: [8, 8],
      format: "rgba8unorm",
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
    });
    const querySet = d.createQuerySet({ type: "occlusion", count: 2 });
    const bundle = d.createRenderBundleEncoder({ colorFormats: ["rgba8unorm"] }).finish();

    const rTable = WgpuRenderPassEncoder as unknown as Record<string, unknown>;
    const origREncode = rTable.encode as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    const origREncodeAndEnd = rTable.encodeAndEnd as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    const origREnd = rTable.end as (pass: number) => unknown;
    let rEncodeCalls = 0;
    let rDirectEndCalls = 0;
    const rBatches: Uint32Array[] = [];
    rTable.encode = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      rEncodeCalls++;
      return origREncode(pass, commands);
    };
    rTable.encodeAndEnd = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      rBatches.push(new Uint32Array((commands as Uint32Array).slice()));
      return origREncodeAndEnd(pass, commands);
    };
    rTable.end = (pass: number) => {
      rDirectEndCalls++;
      return origREnd(pass);
    };

    const cTable = WgpuComputePassEncoder as unknown as Record<string, unknown>;
    const origCEncode = cTable.encode as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    const origCEncodeAndEnd = cTable.encodeAndEnd as (pass: number, commands: ArrayBuffer | ArrayBufferView) => unknown;
    const origCEnd = cTable.end as (pass: number) => unknown;
    let cEncodeCalls = 0;
    let cDirectEndCalls = 0;
    const cBatches: Uint32Array[] = [];
    cTable.encode = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      cEncodeCalls++;
      return origCEncode(pass, commands);
    };
    cTable.encodeAndEnd = (pass: number, commands: ArrayBuffer | ArrayBufferView) => {
      cBatches.push(new Uint32Array((commands as Uint32Array).slice()));
      return origCEncodeAndEnd(pass, commands);
    };
    cTable.end = (pass: number) => {
      cDirectEndCalls++;
      return origCEnd(pass);
    };

    try {
      const enc = d.createCommandEncoder();
      const emptyRender = enc.beginRenderPass({
        colorAttachments: [{ view: target.createView(), clearValue: [0, 0, 0, 1], loadOp: "clear", storeOp: "store" }],
      });
      expect((emptyRender as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      emptyRender.end();
      expect((emptyRender as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      expect(rDirectEndCalls).toBe(1);

      const elidePass = enc.beginRenderPass({
        colorAttachments: [{ view: target.createView(), loadOp: "load", storeOp: "store" }],
      });
      elidePass.setPipeline(pipeline);
      elidePass.setPipeline(pipeline);
      elidePass.setBindGroup(0, group);
      elidePass.setBindGroup(0, group);
      elidePass.setBindGroup(0, group, undefined);
      elidePass.setBindGroup(0, group, null as unknown as Iterable<number>);
      elidePass.setBindGroup(0, group, []);
      expect(
        errorOf(() =>
          (elidePass.setBindGroup as unknown as (...args: unknown[]) => unknown)(
            0,
            group,
            undefined,
            undefined,
            undefined,
          ),
        ),
      ).toBe("TypeError: setBindGroup: the dynamic offsets data must be a Uint32Array");
      expect(
        errorOf(() => (elidePass.setBindGroup as unknown as (...args: unknown[]) => unknown)(0, group, undefined, 0)),
      ).toBe("TypeError: setBindGroup: the dynamic offsets data must be a Uint32Array");
      elidePass.setBindGroup(1, dynGroup, [0]);
      elidePass.setBindGroup(1, dynGroup, [0]);
      elidePass.setBindGroup(1, dynGroup, new Uint32Array([0]));
      elidePass.setBindGroup(1, dynGroup, [256]);
      elidePass.setBindGroup(1, dynGroup, new Uint32Array([99, 256]), 1, 1);
      elidePass.setBindGroup(1, dynGroup, new Uint32Array([99, 0]), 1, 1);
      elidePass.setVertexBuffer(0, vbuf);
      elidePass.setVertexBuffer(0, vbuf, 0);
      elidePass.setVertexBuffer(0, vbuf, 0, 16);
      elidePass.setIndexBuffer(vbuf, "uint16");
      elidePass.setIndexBuffer(vbuf, "uint16", 0);
      elidePass.setIndexBuffer(vbuf, "uint16", 0, 16);
      elidePass.setViewport(0, 0, 8, 8, 0, 1);
      elidePass.setViewport(0, 0, 8, 8, 0, 1);
      elidePass.setScissorRect(0, 0, 8, 8);
      elidePass.setScissorRect(0, 0, 8, 8);
      elidePass.setStencilReference(1);
      elidePass.setStencilReference(1);
      elidePass.setBlendConstant([0.25, 0.5, 0.75, 1]);
      elidePass.setBlendConstant({ r: 0.25, g: 0.5, b: 0.75, a: 1 });
      elidePass.setBlendConstant([0.5, 0.5, 0.75, 1]);
      expect(errorOf(() => elidePass.setBindGroup(0, {} as unknown as GPUBindGroup))).toMatch(/^TypeError:/);
      expect(errorOf(() => elidePass.setBindGroup(1, dynGroup, [-1]))).toMatch(/^TypeError:/);
      expect(errorOf(() => elidePass.setIndexBuffer(vbuf, "uint8" as GPUIndexFormat))).toMatch(/^TypeError:/);
      expect(errorOf(() => elidePass.setViewport(0, 0, Number.NaN, 8, 0, 1))).toMatch(/^TypeError:/);
      expect((elidePass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(
        2 + 4 + 5 + 5 + 5 + 5 + 7 + 4 + 6 + 7 + 5 + 2 + 9 + 9,
      );
      expect(rEncodeCalls).toBe(0);
      elidePass.end();

      const opcodePass = enc.beginRenderPass({
        colorAttachments: [{ view: target.createView(), loadOp: "load", storeOp: "store" }],
        occlusionQuerySet: querySet,
      });
      opcodePass.setPipeline(pipeline);
      opcodePass.setBindGroup(0, group);
      opcodePass.pushDebugGroup("g");
      rEncodeCalls = 0;
      rBatches.length = 0;
      opcodePass.setBlendConstant([0.25, 0.5, 0.75, 1]);
      opcodePass.beginOcclusionQuery(0);
      opcodePass.draw(3);
      opcodePass.endOcclusionQuery();
      opcodePass.executeBundles([bundle]);
      opcodePass.setBlendConstant([0.25, 0.5, 0.75, 1]);
      opcodePass.setPipeline(pipeline);
      opcodePass.setBindGroup(0, group);
      opcodePass.popDebugGroup();
      expect(rEncodeCalls).toBe(0);
      opcodePass.end();
      expect(rEncodeCalls).toBe(0);
      expect((opcodePass as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      expect(rBatches.length).toBe(1);
      expect(rBatches[0].length).toBe(9 + 2 + 2 + 1 + 3 + 9 + 2 + 4 + 1);
      expect(rBatches[0][0]).toBe(OP.setBlendConstant);
      expect(Array.from(rBatches[0].subarray(1, 9))).toEqual([
        ...f64Words(0.25),
        ...f64Words(0.5),
        ...f64Words(0.75),
        ...f64Words(1),
      ]);
      expect(rBatches[0][9]).toBe(OP.beginOcclusionQuery);
      expect(rBatches[0][11]).toBe(OP.draw);
      expect(rBatches[0][12]).toBe(3);
      expect(rBatches[0][13]).toBe(OP.endOcclusionQuery);
      expect(rBatches[0][14]).toBe(OP.executeBundles);
      expect(rBatches[0][15]).toBe(1);
      expect(rBatches[0][17]).toBe(OP.setBlendConstant);
      expect(Array.from(rBatches[0].subarray(18, 26))).toEqual([
        ...f64Words(0.25),
        ...f64Words(0.5),
        ...f64Words(0.75),
        ...f64Words(1),
      ]);
      expect(rBatches[0][26]).toBe(OP.setPipeline);
      expect(rBatches[0][28]).toBe(OP.setBindGroup | FLAG.hasGroup);
      expect(rBatches[0][32]).toBe(OP.popDebugGroup);

      const emptyCompute = enc.beginComputePass();
      emptyCompute.end();
      expect((emptyCompute as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      expect(cDirectEndCalls).toBe(1);

      const computeDebug = enc.beginComputePass();
      computeDebug.pushDebugGroup("cg");
      cEncodeCalls = 0;
      cBatches.length = 0;
      computeDebug.popDebugGroup();
      expect(cEncodeCalls).toBe(0);
      computeDebug.end();
      expect(cEncodeCalls).toBe(0);
      expect((computeDebug as unknown as { [BATCH]: CommandBatch })[BATCH].len).toBe(0);
      expect(cBatches.length).toBe(1);
      expect(Array.from(cBatches[0])).toEqual([OP.popDebugGroup]);
    } finally {
      rTable.encode = origREncode;
      rTable.encodeAndEnd = origREncodeAndEnd;
      rTable.end = origREnd;
      cTable.encode = origCEncode;
      cTable.encodeAndEnd = origCEncodeAndEnd;
      cTable.end = origCEnd;
    }
  });
});
