import { call, WgpuComputePassEncoder } from "../internal/native";
import { HANDLE, handleOf, ObjectBase } from "../internal/object";
import type { SpecGPUComputePassEncoder } from "../types/spec";
import type { GPUBindGroup } from "./GPUBindGroup";
import type { GPUBuffer } from "./GPUBuffer";
import { dynamicOffsets, groupOf, optU32, optU64, u32, u64 } from "./GPUCommandEncoder";
import type { GPUComputePipeline } from "./GPUComputePipeline";
import { bytesOf } from "./GPUQueue";

export class GPUComputePassEncoder extends ObjectBase implements SpecGPUComputePassEncoder {
  declare readonly __brand: "GPUComputePassEncoder";

  setPipeline(pipeline: GPUComputePipeline): undefined {
    const p = handleOf(pipeline, "GPUComputePipeline");
    call(() => WgpuComputePassEncoder.setPipeline(this[HANDLE], p));
    return undefined;
  }

  dispatchWorkgroups(workgroupCountX: number, workgroupCountY?: number, workgroupCountZ?: number): undefined {
    const x = u32(workgroupCountX, "workgroupCountX");
    const y = optU32(workgroupCountY, "workgroupCountY");
    const z = optU32(workgroupCountZ, "workgroupCountZ");
    call(() => WgpuComputePassEncoder.dispatchWorkgroups(this[HANDLE], x, y, z));
    return undefined;
  }

  dispatchWorkgroupsIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    call(() => WgpuComputePassEncoder.dispatchWorkgroupsIndirect(this[HANDLE], b, o));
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
    call(() => WgpuComputePassEncoder.setBindGroup(this[HANDLE], i, group, offsets));
    return undefined;
  }

  setImmediates(rangeOffset: number, data: GPUAllowSharedBufferSource, dataOffset?: number, dataSize?: number): undefined {
    const o = u32(rangeOffset, "rangeOffset");
    const bytes = bytesOf(data, optU64(dataOffset, "dataOffset"), optU64(dataSize, "size"), "setImmediates");
    call(() => WgpuComputePassEncoder.setImmediates(this[HANDLE], o, bytes));
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    call(() => WgpuComputePassEncoder.pushDebugGroup(this[HANDLE], String(groupLabel)));
    return undefined;
  }

  popDebugGroup(): undefined {
    call(() => WgpuComputePassEncoder.popDebugGroup(this[HANDLE]));
    return undefined;
  }

  insertDebugMarker(markerLabel: string): undefined {
    call(() => WgpuComputePassEncoder.insertDebugMarker(this[HANDLE], String(markerLabel)));
    return undefined;
  }

  end(): undefined {
    call(() => WgpuComputePassEncoder.end(this[HANDLE]));
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPUComputePassEncoder";
  }
}
