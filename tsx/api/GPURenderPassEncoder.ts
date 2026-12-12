import { BATCH, CommandBatch, indexFormatCode, OP, opt } from "../internal/batch";
import { call, WgpuRenderPassEncoder } from "../internal/native";
import { HANDLE, handleOf, handleOfKind, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPURenderPassEncoder } from "../types/spec";
import type { GPUBindGroup } from "./GPUBindGroup";
import type { GPUBuffer } from "./GPUBuffer";
import { dynamicOffsets, f32, groupOf, i32, optU32, optU64, u32, u64 } from "./GPUCommandEncoder";
import { bytesOf } from "./GPUQueue";
import type { GPURenderBundle } from "./GPURenderBundle";
import type { GPURenderPipeline } from "./GPURenderPipeline";

function finiteColor(color: unknown): [number, number, number, number] | undefined {
  const rgba: unknown[] = Array.isArray(color)
    ? color
    : typeof color === "object" && color !== null && !(Symbol.iterator in color)
      ? [(color as GPUColorDict).r, (color as GPUColorDict).g, (color as GPUColorDict).b, (color as GPUColorDict).a]
      : [];
  if (rgba.length !== 4 || !rgba.every((v) => typeof v === "number" && Number.isFinite(v))) return undefined;
  return rgba as [number, number, number, number];
}

function flush(pass: GPURenderPassEncoder): void {
  const batch = pass[BATCH];
  if (batch.words.length === 0) return;
  const commands = batch.take();
  call(() => WgpuRenderPassEncoder.encode(pass[HANDLE], commands));
}

export class GPURenderPassEncoder extends ObjectBase implements SpecGPURenderPassEncoder {
  declare readonly __brand: "GPURenderPassEncoder";
  readonly [BATCH] = new CommandBatch();

  setPipeline(pipeline: GPURenderPipeline): undefined {
    const p = handleOfKind(pipeline, "GPURenderPipeline", "RenderPipelineEntry");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setPipeline(this[HANDLE], p));
      return undefined;
    }
    batch.words.push(OP.setPipeline, p);
    batch.hold(pipeline);
    return undefined;
  }

  draw(vertexCount: number, instanceCount?: number, firstVertex?: number, firstInstance?: number): undefined {
    const args = [
      u32(vertexCount, "vertexCount"),
      optU32(instanceCount, "instanceCount"),
      optU32(firstVertex, "firstVertex"),
      optU32(firstInstance, "firstInstance"),
    ] as const;
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.draw(this[HANDLE], ...args));
      return undefined;
    }
    batch.words.push(OP.draw, args[0], opt(args[1]), opt(args[2]), opt(args[3]));
    return undefined;
  }

  drawIndexed(
    indexCount: number,
    instanceCount?: number,
    firstIndex?: number,
    baseVertex?: number,
    firstInstance?: number,
  ): undefined {
    const args = [
      u32(indexCount, "indexCount"),
      optU32(instanceCount, "instanceCount"),
      optU32(firstIndex, "firstIndex"),
      baseVertex === undefined ? undefined : i32(baseVertex, "baseVertex"),
      optU32(firstInstance, "firstInstance"),
    ] as const;
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndexed(this[HANDLE], ...args));
      return undefined;
    }
    batch.words.push(OP.drawIndexed, args[0], opt(args[1]), opt(args[2]), opt(args[3]), opt(args[4]));
    return undefined;
  }

  drawIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndirect(this[HANDLE], b, o));
      return undefined;
    }
    handleOfKind(indirectBuffer, "GPUBuffer", "BufferEntry");
    batch.words.push(OP.drawIndirect, b, o);
    batch.hold(indirectBuffer);
    return undefined;
  }

  drawIndexedIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.drawIndexedIndirect(this[HANDLE], b, o));
      return undefined;
    }
    handleOfKind(indirectBuffer, "GPUBuffer", "BufferEntry");
    batch.words.push(OP.drawIndexedIndirect, b, o);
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
    const group = groupOf(bindGroup);
    const offsets = dynamicOffsets(dynamicOffsetsData, dynamicOffsetsDataStart, dynamicOffsetsDataLength, arguments.length);
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setBindGroup(this[HANDLE], i, group, offsets));
      return undefined;
    }
    if (group !== null) {
      handleOfKind(bindGroup, "GPUBindGroup", "BindGroupEntry");
      batch.hold(bindGroup);
    }
    batch.words.push(OP.setBindGroup, i, opt(group));
    batch.offsets(offsets);
    return undefined;
  }

  setIndexBuffer(buffer: GPUBuffer, indexFormat: GPUIndexFormat, offset?: number, size?: number): undefined {
    const b = handleOf(buffer, "GPUBuffer");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setIndexBuffer(this[HANDLE], b, String(indexFormat), o, s));
      return undefined;
    }
    const format = indexFormatCode(indexFormat);
    handleOfKind(buffer, "GPUBuffer", "BufferEntry");
    batch.words.push(OP.setIndexBuffer, b, format, o ?? 0, opt(s));
    batch.hold(buffer);
    return undefined;
  }

  setVertexBuffer(slot: number, buffer: GPUBuffer | null | undefined, offset?: number, size?: number): undefined {
    const sl = u32(slot, "slot");
    const b = buffer === null || buffer === undefined ? null : handleOf(buffer, "GPUBuffer");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setVertexBuffer(this[HANDLE], sl, b, o, s));
      return undefined;
    }
    if (b !== null) {
      handleOfKind(buffer, "GPUBuffer", "BufferEntry");
      batch.hold(buffer);
    }
    batch.words.push(OP.setVertexBuffer, sl, opt(b), o ?? 0, opt(s));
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
    const args = [
      f32(x, "x"),
      f32(y, "y"),
      f32(width, "width"),
      f32(height, "height"),
      f32(minDepth, "minDepth"),
      f32(maxDepth, "maxDepth"),
    ] as const;
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setViewport(this[HANDLE], ...args));
      return undefined;
    }
    batch.words.push(OP.setViewport, ...args);
    return undefined;
  }

  setScissorRect(x: number, y: number, width: number, height: number): undefined {
    const args = [u32(x, "x"), u32(y, "y"), u32(width, "width"), u32(height, "height")] as const;
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setScissorRect(this[HANDLE], ...args));
      return undefined;
    }
    batch.words.push(OP.setScissorRect, ...args);
    return undefined;
  }

  setBlendConstant(color: GPUColor): undefined {
    const rgba = finiteColor(color);
    const c = rgba === undefined ? wire(color) : undefined;
    flush(this);
    if (rgba === undefined) {
      call(() => WgpuRenderPassEncoder.setBlendConstant(this[HANDLE], c));
    } else {
      call(() => WgpuRenderPassEncoder.setBlendConstantRgba(this[HANDLE], ...rgba));
    }
    return undefined;
  }

  setStencilReference(reference: number): undefined {
    const r = u32(reference, "reference");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuRenderPassEncoder.setStencilReference(this[HANDLE], r));
      return undefined;
    }
    batch.words.push(OP.setStencilReference, r);
    return undefined;
  }

  beginOcclusionQuery(queryIndex: number): undefined {
    const q = u32(queryIndex, "queryIndex");
    flush(this);
    call(() => WgpuRenderPassEncoder.beginOcclusionQuery(this[HANDLE], q));
    return undefined;
  }

  endOcclusionQuery(): undefined {
    flush(this);
    call(() => WgpuRenderPassEncoder.endOcclusionQuery(this[HANDLE]));
    return undefined;
  }

  executeBundles(bundles: Iterable<GPURenderBundle>): undefined {
    const ids = Array.from(bundles, (b) => handleOf(b, "GPURenderBundle"));
    flush(this);
    call(() => WgpuRenderPassEncoder.executeBundles(this[HANDLE], ids));
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    const label = String(groupLabel);
    flush(this);
    call(() => WgpuRenderPassEncoder.pushDebugGroup(this[HANDLE], label));
    return undefined;
  }

  popDebugGroup(): undefined {
    flush(this);
    call(() => WgpuRenderPassEncoder.popDebugGroup(this[HANDLE]));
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
    const commands = batch.take();
    call(() => WgpuRenderPassEncoder.encodeAndEnd(this[HANDLE], commands));
    batch.ended = true;
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPURenderPassEncoder";
  }
}
