import { call, translate, WgpuRenderBundleEncoder } from "../internal/native";
import { HANDLE, handleOf, INTERNAL, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPURenderBundleEncoder } from "../types/spec";
import type { GPUBindGroup } from "./GPUBindGroup";
import type { GPUBuffer } from "./GPUBuffer";
import { dynamicOffsets, groupOf, i32, optU32, optU64, plainLabel, u32, u64 } from "./GPUCommandEncoder";
import type { GPUDevice } from "./GPUDevice";
import { bytesOf } from "./GPUQueue";
import { GPURenderBundle } from "./GPURenderBundle";
import type { GPURenderPipeline } from "./GPURenderPipeline";

export class GPURenderBundleEncoder extends ObjectBase implements SpecGPURenderBundleEncoder {
  declare readonly __brand: "GPURenderBundleEncoder";

  finish(descriptor?: GPURenderBundleDescriptor): GPURenderBundle {
    const plain = plainLabel(descriptor);
    const label = descriptor?.label;
    let id: number;
    try {
      id =
        plain && !label
          ? WgpuRenderBundleEncoder.finishPlain(this[HANDLE])
          : WgpuRenderBundleEncoder.finish(this[HANDLE], wire(descriptor ?? {}));
    } catch (error) {
      throw translate(error);
    }
    return new GPURenderBundle(INTERNAL, id, label);
  }

  setPipeline(pipeline: GPURenderPipeline): undefined {
    const p = handleOf(pipeline, "GPURenderPipeline");
    try {
      WgpuRenderBundleEncoder.setPipeline(this[HANDLE], p);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  setIndexBuffer(buffer: GPUBuffer, indexFormat: GPUIndexFormat, offset?: number, size?: number): undefined {
    const b = handleOf(buffer, "GPUBuffer");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    try {
      WgpuRenderBundleEncoder.setIndexBuffer(this[HANDLE], b, String(indexFormat), o, s);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  setVertexBuffer(slot: number, buffer: GPUBuffer | null | undefined, offset?: number, size?: number): undefined {
    const sl = u32(slot, "slot");
    const b = buffer === null || buffer === undefined ? null : handleOf(buffer, "GPUBuffer");
    const o = optU64(offset, "offset");
    const s = optU64(size, "size");
    try {
      WgpuRenderBundleEncoder.setVertexBuffer(this[HANDLE], sl, b, o, s);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  draw(vertexCount: number, instanceCount?: number, firstVertex?: number, firstInstance?: number): undefined {
    const vc = u32(vertexCount, "vertexCount");
    const ic = optU32(instanceCount, "instanceCount");
    const fv = optU32(firstVertex, "firstVertex");
    const fi = optU32(firstInstance, "firstInstance");
    try {
      WgpuRenderBundleEncoder.draw(this[HANDLE], vc, ic, fv, fi);
    } catch (error) {
      throw translate(error);
    }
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
    const firstInst = optU32(firstInstance, "firstInstance");
    try {
      WgpuRenderBundleEncoder.drawIndexed(this[HANDLE], ic, inst, fi, bv, firstInst);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  drawIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    try {
      WgpuRenderBundleEncoder.drawIndirect(this[HANDLE], b, o);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  drawIndexedIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    try {
      WgpuRenderBundleEncoder.drawIndexedIndirect(this[HANDLE], b, o);
    } catch (error) {
      throw translate(error);
    }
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
    try {
      WgpuRenderBundleEncoder.setBindGroup(this[HANDLE], i, group, offsets);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  setImmediates(rangeOffset: number, data: GPUAllowSharedBufferSource, dataOffset?: number, dataSize?: number): undefined {
    const o = u32(rangeOffset, "rangeOffset");
    const bytes = bytesOf(data, optU64(dataOffset, "dataOffset"), optU64(dataSize, "size"), "setImmediates");
    try {
      WgpuRenderBundleEncoder.setImmediates(this[HANDLE], o, bytes);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    void String(groupLabel);
    call(() => WgpuRenderBundleEncoder.pushDebugGroup(this[HANDLE]));
    return undefined;
  }

  popDebugGroup(): undefined {
    call(() => WgpuRenderBundleEncoder.popDebugGroup(this[HANDLE]));
    return undefined;
  }

  insertDebugMarker(markerLabel: string): undefined {
    void String(markerLabel);
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPURenderBundleEncoder";
  }
}

export function createRenderBundleEncoder(
  device: GPUDevice,
  descriptor: GPURenderBundleEncoderDescriptor,
): GPURenderBundleEncoder {
  const id = call(() => WgpuRenderBundleEncoder.create(device[HANDLE], wire(descriptor)));
  return new GPURenderBundleEncoder(INTERNAL, id, descriptor.label);
}
