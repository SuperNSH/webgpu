import { call, WgpuCommandEncoder } from "../internal/native";
import { HANDLE, handleOf, INTERNAL, ObjectBase } from "../internal/object";
import { enforceRange, optionalRange, U32_MAX, U64_MAX } from "../internal/range";
import { wire } from "../internal/wire";
import type { SpecGPUCommandEncoder } from "../types/spec";
import type { GPUBuffer } from "./GPUBuffer";
import { GPUCommandBuffer } from "./GPUCommandBuffer";
import { GPUComputePassEncoder } from "./GPUComputePassEncoder";
import type { GPUDevice } from "./GPUDevice";
import type { GPUQuerySet } from "./GPUQuerySet";
import { GPURenderPassEncoder } from "./GPURenderPassEncoder";

export function u32(value: unknown, name: string): number {
  return enforceRange(value, name, U32_MAX);
}

export function optU32(value: unknown, name: string): number | undefined {
  return optionalRange(value, name, U32_MAX);
}

export function i32(value: unknown, name: string): number {
  const n = Number(value);
  if (!Number.isFinite(n)) throw new TypeError(`${name}: ${String(value)} is not a finite integer`);
  const t = Math.trunc(n);
  if (t < -0x80000000 || t > 0x7fffffff) throw new TypeError(`${name}: ${String(value)} is outside [-2^31, 2^31 - 1]`);
  return t + 0;
}

export function u64(value: unknown, name: string): number {
  return enforceRange(value, name, U64_MAX);
}

export function optU64(value: unknown, name: string): number | undefined {
  return optionalRange(value, name, U64_MAX);
}

export function f32(value: unknown, name: string): number {
  const n = Number(value);
  if (!Number.isFinite(n)) throw new TypeError(`${name} (${String(value)}) is not a finite number`);
  return n;
}

export function dynamicOffsets(
  offsets: Iterable<number> | Uint32Array | undefined,
  dataStart: number | undefined,
  dataLength: number | undefined,
  argumentCount: number,
): Uint32Array | number[] {
  if (argumentCount >= 5 || dataStart !== undefined || dataLength !== undefined) {
    if (!(offsets instanceof Uint32Array)) {
      throw new TypeError("setBindGroup: the dynamic offsets data must be a Uint32Array");
    }
    const start = u64(dataStart ?? 0, "dynamicOffsetsDataStart");
    const length = u32(dataLength ?? 0, "dynamicOffsetsDataLength");
    if (start + length > offsets.length) {
      throw new RangeError(
        `setBindGroup: dynamicOffsetsDataStart ${start} + dynamicOffsetsDataLength ${length} > ${offsets.length}`,
      );
    }
    return offsets.subarray(start, start + length);
  }
  if (offsets === undefined || offsets === null) return [];
  if (offsets instanceof Uint32Array) return offsets;
  return Array.from(offsets as Iterable<number>, (o, i) => u32(o, `dynamicOffsets[${i}]`));
}

export function groupOf(bindGroup: unknown): number | null {
  return bindGroup === null || bindGroup === undefined ? null : handleOf(bindGroup, "GPUBindGroup");
}

export class GPUCommandEncoder extends ObjectBase implements SpecGPUCommandEncoder {
  declare readonly __brand: "GPUCommandEncoder";

  beginRenderPass(descriptor: GPURenderPassDescriptor): GPURenderPassEncoder {
    const id = call(() => WgpuCommandEncoder.beginRenderPass(this[HANDLE], wire(descriptor)));
    return new GPURenderPassEncoder(INTERNAL, id, descriptor.label);
  }

  beginComputePass(descriptor?: GPUComputePassDescriptor): GPUComputePassEncoder {
    const id = call(() => WgpuCommandEncoder.beginComputePass(this[HANDLE], wire(descriptor ?? {})));
    return new GPUComputePassEncoder(INTERNAL, id, descriptor?.label);
  }

  copyBufferToBuffer(source: GPUBuffer, destination: GPUBuffer, size?: number): undefined;
  copyBufferToBuffer(
    source: GPUBuffer,
    sourceOffset: number,
    destination: GPUBuffer,
    destinationOffset: number,
    size?: number,
  ): undefined;
  copyBufferToBuffer(
    source: GPUBuffer,
    a: number | GPUBuffer,
    b?: GPUBuffer | number,
    c?: number,
    d?: number,
  ): undefined {
    const [sourceOffset, destination, destinationOffset, size] =
      typeof a === "object" ? [0, a, 0, b as number | undefined] : [a, b as GPUBuffer, c ?? 0, d];
    const src = handleOf(source, "GPUBuffer");
    const dst = handleOf(destination, "GPUBuffer");
    const so = u64(sourceOffset, "sourceOffset");
    const dso = u64(destinationOffset, "destinationOffset");
    const sz = optU64(size, "size");
    call(() => WgpuCommandEncoder.copyBufferToBuffer(this[HANDLE], src, so, dst, dso, sz));
    return undefined;
  }

  copyBufferToTexture(
    source: GPUTexelCopyBufferInfo,
    destination: GPUTexelCopyTextureInfo,
    copySize: GPUExtent3DStrict,
  ): undefined {
    call(() =>
      WgpuCommandEncoder.copyBufferToTexture(this[HANDLE], wire(source), wire(destination), wire(copySize)),
    );
    return undefined;
  }

  copyTextureToBuffer(
    source: GPUTexelCopyTextureInfo,
    destination: GPUTexelCopyBufferInfo,
    copySize: GPUExtent3DStrict,
  ): undefined {
    call(() =>
      WgpuCommandEncoder.copyTextureToBuffer(this[HANDLE], wire(source), wire(destination), wire(copySize)),
    );
    return undefined;
  }

  copyTextureToTexture(
    source: GPUTexelCopyTextureInfo,
    destination: GPUTexelCopyTextureInfo,
    copySize: GPUExtent3DStrict,
  ): undefined {
    call(() =>
      WgpuCommandEncoder.copyTextureToTexture(this[HANDLE], wire(source), wire(destination), wire(copySize)),
    );
    return undefined;
  }

  clearBuffer(buffer: GPUBuffer, offset?: number, size?: number): undefined {
    const id = handleOf(buffer, "GPUBuffer");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    call(() => WgpuCommandEncoder.clearBuffer(this[HANDLE], id, o, s));
    return undefined;
  }

  resolveQuerySet(
    querySet: GPUQuerySet,
    firstQuery: number,
    queryCount: number,
    destination: GPUBuffer,
    destinationOffset: number,
  ): undefined {
    const set = handleOf(querySet, "GPUQuerySet");
    const dst = handleOf(destination, "GPUBuffer");
    const first = u32(firstQuery, "firstQuery");
    const count = u32(queryCount, "queryCount");
    const offset = u64(destinationOffset, "destinationOffset");
    call(() => WgpuCommandEncoder.resolveQuerySet(this[HANDLE], set, first, count, dst, offset));
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    call(() => WgpuCommandEncoder.pushDebugGroup(this[HANDLE], String(groupLabel)));
    return undefined;
  }

  popDebugGroup(): undefined {
    call(() => WgpuCommandEncoder.popDebugGroup(this[HANDLE]));
    return undefined;
  }

  insertDebugMarker(markerLabel: string): undefined {
    call(() => WgpuCommandEncoder.insertDebugMarker(this[HANDLE], String(markerLabel)));
    return undefined;
  }

  finish(descriptor?: GPUCommandBufferDescriptor): GPUCommandBuffer {
    const id = plainLabel(descriptor)
      ? call(() => WgpuCommandEncoder.finishPlain(this[HANDLE]))
      : call(() => WgpuCommandEncoder.finish(this[HANDLE], wire(descriptor ?? {})));
    return new GPUCommandBuffer(INTERNAL, id, descriptor?.label);
  }

  get [Symbol.toStringTag](): string {
    return "GPUCommandEncoder";
  }
}

export function plainLabel(descriptor: unknown): descriptor is { label?: string } | undefined | null {
  if (descriptor === undefined || descriptor === null) return true;
  if (typeof descriptor !== "object" || Array.isArray(descriptor)) return false;
  const label = (descriptor as { label?: unknown }).label;
  return label === undefined || typeof label === "string";
}

export function createCommandEncoder(device: GPUDevice, descriptor?: GPUCommandEncoderDescriptor): GPUCommandEncoder {
  const id = plainLabel(descriptor)
    ? call(() => WgpuCommandEncoder.createLabeled(device[HANDLE], descriptor?.label))
    : call(() => WgpuCommandEncoder.create(device[HANDLE], wire(descriptor ?? {})));
  return new GPUCommandEncoder(INTERNAL, id, descriptor?.label);
}
