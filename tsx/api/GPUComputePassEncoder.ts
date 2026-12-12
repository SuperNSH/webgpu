import { BATCH, CommandBatch, OP, opt } from "../internal/batch";
import { call, WgpuComputePassEncoder } from "../internal/native";
import { HANDLE, handleOf, handleOfKind, ObjectBase } from "../internal/object";
import type { SpecGPUComputePassEncoder } from "../types/spec";
import type { GPUBindGroup } from "./GPUBindGroup";
import type { GPUBuffer } from "./GPUBuffer";
import { dynamicOffsets, groupOf, optU32, optU64, u32, u64 } from "./GPUCommandEncoder";
import type { GPUComputePipeline } from "./GPUComputePipeline";
import { bytesOf } from "./GPUQueue";

function flush(pass: GPUComputePassEncoder): void {
  const batch = pass[BATCH];
  if (batch.words.length === 0) return;
  const commands = batch.take();
  call(() => WgpuComputePassEncoder.encode(pass[HANDLE], commands));
}

export class GPUComputePassEncoder extends ObjectBase implements SpecGPUComputePassEncoder {
  declare readonly __brand: "GPUComputePassEncoder";
  readonly [BATCH] = new CommandBatch();

  setPipeline(pipeline: GPUComputePipeline): undefined {
    const p = handleOfKind(pipeline, "GPUComputePipeline", "ComputePipelineEntry");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuComputePassEncoder.setPipeline(this[HANDLE], p));
      return undefined;
    }
    batch.words.push(OP.setPipeline, p);
    batch.hold(pipeline);
    return undefined;
  }

  dispatchWorkgroups(workgroupCountX: number, workgroupCountY?: number, workgroupCountZ?: number): undefined {
    const x = u32(workgroupCountX, "workgroupCountX");
    const y = optU32(workgroupCountY, "workgroupCountY");
    const z = optU32(workgroupCountZ, "workgroupCountZ");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuComputePassEncoder.dispatchWorkgroups(this[HANDLE], x, y, z));
      return undefined;
    }
    batch.words.push(OP.dispatchWorkgroups, x, opt(y), opt(z));
    return undefined;
  }

  dispatchWorkgroupsIndirect(indirectBuffer: GPUBuffer, indirectOffset: number): undefined {
    const b = handleOf(indirectBuffer, "GPUBuffer");
    const o = u64(indirectOffset, "indirectOffset");
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuComputePassEncoder.dispatchWorkgroupsIndirect(this[HANDLE], b, o));
      return undefined;
    }
    handleOfKind(indirectBuffer, "GPUBuffer", "BufferEntry");
    batch.words.push(OP.dispatchWorkgroupsIndirect, b, o);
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
      call(() => WgpuComputePassEncoder.setBindGroup(this[HANDLE], i, group, offsets));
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

  setImmediates(rangeOffset: number, data: GPUAllowSharedBufferSource, dataOffset?: number, dataSize?: number): undefined {
    const o = u32(rangeOffset, "rangeOffset");
    const bytes = bytesOf(data, optU64(dataOffset, "dataOffset"), optU64(dataSize, "size"), "setImmediates");
    flush(this);
    call(() => WgpuComputePassEncoder.setImmediates(this[HANDLE], o, bytes));
    return undefined;
  }

  pushDebugGroup(groupLabel: string): undefined {
    const label = String(groupLabel);
    flush(this);
    call(() => WgpuComputePassEncoder.pushDebugGroup(this[HANDLE], label));
    return undefined;
  }

  popDebugGroup(): undefined {
    flush(this);
    call(() => WgpuComputePassEncoder.popDebugGroup(this[HANDLE]));
    return undefined;
  }

  insertDebugMarker(markerLabel: string): undefined {
    const label = String(markerLabel);
    flush(this);
    call(() => WgpuComputePassEncoder.insertDebugMarker(this[HANDLE], label));
    return undefined;
  }

  end(): undefined {
    const batch = this[BATCH];
    if (batch.ended) {
      call(() => WgpuComputePassEncoder.end(this[HANDLE]));
      return undefined;
    }
    const commands = batch.take();
    call(() => WgpuComputePassEncoder.encodeAndEnd(this[HANDLE], commands));
    batch.ended = true;
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPUComputePassEncoder";
  }
}
