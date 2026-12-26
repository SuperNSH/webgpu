import {
  BATCH,
  batchBindGroupIterable,
  batchBindGroupNone,
  batchBindGroupSlice,
  type BindGroupState,
  CommandBatch,
  FLAG,
  indexFormatCode,
  OP,
  resetBindGroups,
  u64Hi,
  u64Lo,
} from "../internal/batch";
import { call, WgpuRenderPassEncoder } from "../internal/native";
import { HANDLE, handleOf, handleOfKind, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPURenderPassEncoder } from "../types/spec";
import type { GPUBindGroup } from "./GPUBindGroup";
import type { GPUBuffer } from "./GPUBuffer";
import { dynamicOffsets, f32, i32, optU32, optU64, u32, u64 } from "./GPUCommandEncoder";
import { bytesOf } from "./GPUQueue";
import type { GPURenderBundle } from "./GPURenderBundle";
import type { GPURenderPipeline } from "./GPURenderPipeline";

interface VertexBufferState {
  id: number | null | undefined;
  offset: number;
  size: number | undefined;
}

function flush(pass: GPURenderPassEncoder): void {
  const batch = pass[BATCH];
  if (batch.len === 0) return;
  const commands = batch.take();
  call(() => WgpuRenderPassEncoder.encode(pass[HANDLE], commands));
}

export class GPURenderPassEncoder extends ObjectBase implements SpecGPURenderPassEncoder {
  declare readonly __brand: "GPURenderPassEncoder";
  readonly [BATCH] = new CommandBatch();
  private lastPipeline: number | undefined;
  private readonly bindGroups: BindGroupState[] = [];
  private readonly vertexBuffers: VertexBufferState[] = [];
  private lastIndexBuffer: number | undefined;
  private lastIndexFormat = 0;
  private lastIndexOffset = 0;
  private lastIndexSize: number | undefined;
  private hasViewport = false;
  private vpX = 0;
  private vpY = 0;
  private vpW = 0;
  private vpH = 0;
  private vpMin = 0;
  private vpMax = 0;
  private hasScissor = false;
  private scX = 0;
  private scY = 0;
  private scW = 0;
  private scH = 0;
  private lastStencilRef: number | undefined;
  private hasBlendConstant = false;
  private bcR = 0;
  private bcG = 0;
  private bcB = 0;
  private bcA = 0;

  private resetState(): void {
    this.lastPipeline = undefined;
    resetBindGroups(this.bindGroups);
    for (let i = 0; i < this.vertexBuffers.length; i++) {
      const slot = this.vertexBuffers[i];
      if (slot !== undefined) slot.id = undefined;
    }
    this.lastIndexBuffer = undefined;
    this.hasViewport = false;
    this.hasScissor = false;
    this.lastStencilRef = undefined;
    this.hasBlendConstant = false;
  }

  setPipeline(pipeline: GPURenderPipeline): undefined {
    const p = handleOfKind(pipeline, "GPURenderPipeline", "RenderPipelineEntry");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setPipeline(this[HANDLE], p));
      return undefined;
    }
    if (this.lastPipeline === p) return undefined;
    this.lastPipeline = p;
    batch.push2(OP.setPipeline, p);
    batch.hold(pipeline);
    return undefined;
  }

  draw(vertexCount: number, instanceCount?: number, firstVertex?: number, firstInstance?: number): undefined {
    const vc = u32(vertexCount, "vertexCount");
    const ic = optU32(instanceCount, "instanceCount");
    const fv = optU32(firstVertex, "firstVertex");
    const fi = optU32(firstInstance, "firstInstance");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.draw(this[HANDLE], vc, ic, fv, fi));
      return undefined;
    }
    if (ic === undefined && fv === undefined && fi === undefined) {
      batch.push2(OP.draw, vc);
      return undefined;
    }
    batch.pushDraw(vc, ic, fv, fi);
    return undefined;
  }

  drawIndexed(
    indexCount: number,
    instanceCount?: number,
    firstIndex?: number,
    baseVertex?: number,
    firstInstance?: number,
  ): undefined {
    const ic = u32(indexCount, "indexCount");
    const inst = optU32(instanceCount, "instanceCount");
    const fi = optU32(firstIndex, "firstIndex");
    const bv = baseVertex === undefined ? undefined : i32(baseVertex, "baseVertex");
    const fins = optU32(firstInstance, "firstInstance");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndexed(this[HANDLE], ic, inst, fi, bv, fins));
      return undefined;
    }
    if (inst === undefined && fi === undefined && bv === undefined && fins === undefined) {
      batch.push2(OP.drawIndexed, ic);
      return undefined;
    }
    batch.pushDrawIndexed(ic, inst, fi, bv, fins);
    return undefined;
  }

  drawIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOfKind(indirectBuffer, "GPUBuffer", "BufferEntry");
    const o = u64(indirectOffset, "indirectOffset");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndirect(this[HANDLE], b, o));
      return undefined;
    }
    batch.pushIndirect(OP.drawIndirect, b, o);
    batch.hold(indirectBuffer);
    return undefined;
  }

  drawIndexedIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOfKind(indirectBuffer, "GPUBuffer", "BufferEntry");
    const o = u64(indirectOffset, "indirectOffset");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndexedIndirect(this[HANDLE], b, o));
      return undefined;
    }
    batch.pushIndirect(OP.drawIndexedIndirect, b, o);
    batch.hold(indirectBuffer);
    return undefined;
  }

  setBindGroup(
    index: number,
    bindGroup: GPUBindGroup | null | undefined,
    dynamicOffsetsData?: Iterable<number> | Uint32Array,
    dynamicOffsetsDataStart?: number,
    dynamicOffsetsDataLength?: number,
  ): undefined {
    const i = u32(index, "index");
    const group =
      bindGroup === null || bindGroup === undefined ? null : handleOfKind(bindGroup, "GPUBindGroup", "BindGroupEntry");
    const batch = this[BATCH];
    if (batch.ended) {
      const offsets = dynamicOffsets(
        dynamicOffsetsData,
        dynamicOffsetsDataStart,
        dynamicOffsetsDataLength,
        arguments.length,
      );
      call(() => WgpuRenderPassEncoder.setBindGroup(this[HANDLE], i, group, offsets));
      return undefined;
    }
    if (
      arguments.length < 5 &&
      (dynamicOffsetsData === undefined || dynamicOffsetsData === null) &&
      dynamicOffsetsDataStart === undefined &&
      dynamicOffsetsDataLength === undefined
    ) {
      batchBindGroupNone(batch, this.bindGroups, i, bindGroup, group);
      return undefined;
    }
    if (arguments.length >= 5 || dynamicOffsetsDataStart !== undefined || dynamicOffsetsDataLength !== undefined) {
      if (!(dynamicOffsetsData instanceof Uint32Array)) {
        throw new TypeError("setBindGroup: the dynamic offsets data must be a Uint32Array");
      }
      const start = u64(dynamicOffsetsDataStart ?? 0, "dynamicOffsetsDataStart");
      const length = u32(dynamicOffsetsDataLength ?? 0, "dynamicOffsetsDataLength");
      if (start + length > dynamicOffsetsData.length) {
        throw new RangeError(
          `setBindGroup: dynamicOffsetsDataStart ${start} + dynamicOffsetsDataLength ${length} > ${dynamicOffsetsData.length}`,
        );
      }
      batchBindGroupSlice(batch, this.bindGroups, i, bindGroup, group, dynamicOffsetsData, start, length);
      return undefined;
    }
    if (dynamicOffsetsData instanceof Uint32Array) {
      batchBindGroupSlice(
        batch,
        this.bindGroups,
        i,
        bindGroup,
        group,
        dynamicOffsetsData,
        0,
        dynamicOffsetsData.length,
      );
      return undefined;
    }
    batchBindGroupIterable(batch, this.bindGroups, i, bindGroup, group, dynamicOffsetsData as Iterable<number>);
    return undefined;
  }

  setIndexBuffer(buffer: GPUBuffer, indexFormat: GPUIndexFormat, offset?: number, size?: number): undefined {
    const b = handleOfKind(buffer, "GPUBuffer", "BufferEntry");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setIndexBuffer(this[HANDLE], b, String(indexFormat), o, s));
      return undefined;
    }
    const format = indexFormatCode(indexFormat);
    const effOffset = o ?? 0;
    if (
      this.lastIndexBuffer === b &&
      this.lastIndexFormat === format &&
      this.lastIndexOffset === effOffset &&
      this.lastIndexSize === s
    ) {
      return undefined;
    }
    this.lastIndexBuffer = b;
    this.lastIndexFormat = format;
    this.lastIndexOffset = effOffset;
    this.lastIndexSize = s;
    const header = OP.setIndexBuffer | (format === 1 ? FLAG.isUint32 : 0) | (s !== undefined ? FLAG.hasSize : 0);
    if (s !== undefined) {
      batch.push6(header, b, u64Lo(effOffset), u64Hi(effOffset), u64Lo(s), u64Hi(s));
    } else {
      batch.push4(header, b, u64Lo(effOffset), u64Hi(effOffset));
    }
    batch.hold(buffer);
    return undefined;
  }

  setVertexBuffer(slot: number, buffer: GPUBuffer | null | undefined, offset?: number, size?: number): undefined {
    const sl = u32(slot, "slot");
    const b = buffer === null || buffer === undefined ? null : handleOfKind(buffer, "GPUBuffer", "BufferEntry");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setVertexBuffer(this[HANDLE], sl, b, o, s));
      return undefined;
    }
    const effOffset = o ?? 0;
    if (sl < 32) {
      const prev = this.vertexBuffers[sl];
      if (prev !== undefined && prev.id === b && prev.offset === effOffset && prev.size === s) {
        return undefined;
      }
      if (prev === undefined) {
        this.vertexBuffers[sl] = { id: b, offset: effOffset, size: s };
      } else {
        prev.id = b;
        prev.offset = effOffset;
        prev.size = s;
      }
    }
    if (b !== null) {
      batch.hold(buffer);
      if (s !== undefined) {
        batch.push7(
          OP.setVertexBuffer | FLAG.hasBuffer | FLAG.hasSize,
          sl,
          b,
          u64Lo(effOffset),
          u64Hi(effOffset),
          u64Lo(s),
          u64Hi(s),
        );
      } else {
        batch.push5(OP.setVertexBuffer | FLAG.hasBuffer, sl, b, u64Lo(effOffset), u64Hi(effOffset));
      }
    } else if (s !== undefined) {
      batch.push6(OP.setVertexBuffer | FLAG.hasSize, sl, u64Lo(effOffset), u64Hi(effOffset), u64Lo(s), u64Hi(s));
    } else {
      batch.push4(OP.setVertexBuffer, sl, u64Lo(effOffset), u64Hi(effOffset));
    }
    return undefined;
  }

  setImmediates(rangeOffset: number, data: GPUAllowSharedBufferSource, dataOffset?: number, dataSize?: number): undefined {
    const o = u32(rangeOffset, "rangeOffset");
    const bytes = bytesOf(data, optU64(dataOffset, "dataOffset"), optU64(dataSize, "size"), "setImmediates");
    flush(this);
    call(() => WgpuRenderPassEncoder.setImmediates(this[HANDLE], o, bytes));
    return undefined;
  }

  setViewport(x: number, y: number, width: number, height: number, minDepth: number, maxDepth: number): undefined {
    const vx = f32(x, "x");
    const vy = f32(y, "y");
    const vw = f32(width, "width");
    const vh = f32(height, "height");
    const vMin = f32(minDepth, "minDepth");
    const vMax = f32(maxDepth, "maxDepth");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setViewport(this[HANDLE], vx, vy, vw, vh, vMin, vMax));
      return undefined;
    }
    if (
      this.hasViewport &&
      this.vpX === vx &&
      this.vpY === vy &&
      this.vpW === vw &&
      this.vpH === vh &&
      this.vpMin === vMin &&
      this.vpMax === vMax
    ) {
      return undefined;
    }
    this.hasViewport = true;
    this.vpX = vx;
    this.vpY = vy;
    this.vpW = vw;
    this.vpH = vh;
    this.vpMin = vMin;
    this.vpMax = vMax;
    batch.pushViewport(OP.setViewport, vx, vy, vw, vh, vMin, vMax);
    return undefined;
  }

  setScissorRect(x: number, y: number, width: number, height: number): undefined {
    const sx = u32(x, "x");
    const sy = u32(y, "y");
    const sw = u32(width, "width");
    const sh = u32(height, "height");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setScissorRect(this[HANDLE], sx, sy, sw, sh));
      return undefined;
    }
    if (this.hasScissor && this.scX === sx && this.scY === sy && this.scW === sw && this.scH === sh) {
      return undefined;
    }
    this.hasScissor = true;
    this.scX = sx;
    this.scY = sy;
    this.scW = sw;
    this.scH = sh;
    batch.push5(OP.setScissorRect, sx, sy, sw, sh);
    return undefined;
  }

  setBlendConstant(color: GPUColor): undefined {
    let r = 0;
    let g = 0;
    let b = 0;
    let a = 0;
    let finite = false;
    if (Array.isArray(color)) {
      if (
        color.length === 4 &&
        typeof color[0] === "number" &&
        Number.isFinite(color[0]) &&
        typeof color[1] === "number" &&
        Number.isFinite(color[1]) &&
        typeof color[2] === "number" &&
        Number.isFinite(color[2]) &&
        typeof color[3] === "number" &&
        Number.isFinite(color[3])
      ) {
        r = color[0];
        g = color[1];
        b = color[2];
        a = color[3];
        finite = true;
      }
    } else if (typeof color === "object" && color !== null && !(Symbol.iterator in color)) {
      const dict = color as GPUColorDict;
      if (
        typeof dict.r === "number" &&
        Number.isFinite(dict.r) &&
        typeof dict.g === "number" &&
        Number.isFinite(dict.g) &&
        typeof dict.b === "number" &&
        Number.isFinite(dict.b) &&
        typeof dict.a === "number" &&
        Number.isFinite(dict.a)
      ) {
        r = dict.r;
        g = dict.g;
        b = dict.b;
        a = dict.a;
        finite = true;
      }
    }
    const batch = this[BATCH];
    if (!finite) {
      const c = wire(color);
      this.hasBlendConstant = false;
      flush(this);
      call(() => WgpuRenderPassEncoder.setBlendConstant(this[HANDLE], c));
      return undefined;
    }
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setBlendConstantRgba(this[HANDLE], r, g, b, a));
      return undefined;
    }
    if (
      this.hasBlendConstant &&
      this.bcR === r &&
      this.bcG === g &&
      this.bcB === b &&
      this.bcA === a
    ) {
      return undefined;
    }
    this.hasBlendConstant = true;
    this.bcR = r;
    this.bcG = g;
    this.bcB = b;
    this.bcA = a;
    batch.pushBlendConstant(OP.setBlendConstant, r, g, b, a);
    return undefined;
  }

  setStencilReference(reference: number): undefined {
    const r = u32(reference, "reference");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setStencilReference(this[HANDLE], r));
      return undefined;
    }
    if (this.lastStencilRef === r) return undefined;
    this.lastStencilRef = r;
    batch.push2(OP.setStencilReference, r);
    return undefined;
  }

  beginOcclusionQuery(queryIndex: number): undefined {
    const q = u32(queryIndex, "queryIndex");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.beginOcclusionQuery(this[HANDLE], q));
      return undefined;
    }
    batch.push2(OP.beginOcclusionQuery, q);
    return undefined;
  }

  endOcclusionQuery(): undefined {
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.endOcclusionQuery(this[HANDLE]));
      return undefined;
    }
    batch.push1(OP.endOcclusionQuery);
    return undefined;
  }

  executeBundles(bundles: Iterable<GPURenderBundle>): undefined {
    const list = Array.isArray(bundles) ? bundles : Array.from(bundles);
    const count = list.length;
    const ids = new Array<number>(count);
    for (let i = 0; i < count; i++) {
      ids[i] = handleOf(list[i], "GPURenderBundle");
    }
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.executeBundles(this[HANDLE], ids));
      return undefined;
    }
    batch.push2(OP.executeBundles, count);
    for (let i = 0; i < count; i++) {
      batch.push1(ids[i]);
      batch.hold(list[i]);
    }
    // why: WebGPU clears bound pipeline, bind groups, vertex, and index state after executeBundles.
    this.resetState();
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    const label = String(groupLabel);
    flush(this);
    call(() => WgpuRenderPassEncoder.pushDebugGroup(this[HANDLE], label));
    return undefined;
  }

  popDebugGroup(): undefined {
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.popDebugGroup(this[HANDLE]));
      return undefined;
    }
    batch.push1(OP.popDebugGroup);
    return undefined;
  }

  insertDebugMarker(markerLabel: string): undefined {
    const label = String(markerLabel);
    flush(this);
    call(() => WgpuRenderPassEncoder.insertDebugMarker(this[HANDLE], label));
    return undefined;
  }

  end(): undefined {
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.end(this[HANDLE]));
      return undefined;
    }
    if (batch.len === 0) {
      call(() => WgpuRenderPassEncoder.end(this[HANDLE]));
    } else {
      const commands = batch.take();
      call(() => WgpuRenderPassEncoder.encodeAndEnd(this[HANDLE], commands));
    }
    batch.ended = true;
    batch.recycle();
    this.resetState();
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPURenderPassEncoder";
  }
}
