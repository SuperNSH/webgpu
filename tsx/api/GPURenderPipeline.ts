import { call, callAsync, WgpuRenderPipeline } from "../internal/native";
import { HANDLE, INTERNAL, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPURenderPipeline } from "../types/spec";
import { GPUBindGroupLayout } from "./GPUBindGroupLayout";
import { enforceRange, U32_MAX } from "./GPUBuffer";
import type { GPUDevice } from "./GPUDevice";
import { GPUPipelineError } from "./errors";

export class GPURenderPipeline extends ObjectBase implements SpecGPURenderPipeline {
  get __brand(): "GPURenderPipeline" {
    return "GPURenderPipeline";
  }

  getBindGroupLayout(index: number): GPUBindGroupLayout {
    index = enforceRange(index, "getBindGroupLayout index", U32_MAX);
    const id = call(() => WgpuRenderPipeline.getBindGroupLayout(this[HANDLE], index));
    return new GPUBindGroupLayout(INTERNAL, id, undefined);
  }

  get [Symbol.toStringTag](): string {
    return "GPURenderPipeline";
  }
}

export function createRenderPipeline(
  device: GPUDevice,
  descriptor: GPURenderPipelineDescriptor,
): GPURenderPipeline {
  const id = call(() => WgpuRenderPipeline.create(device[HANDLE], wire(descriptor)));
  return new GPURenderPipeline(INTERNAL, id, descriptor.label);
}

export type AsyncPipeline = { id: number } | { error: { reason: GPUPipelineErrorReason; message: string } };

export function pipelineId(result: AsyncPipeline): number {
  if ("error" in result) {
    throw new GPUPipelineError(result.error.message, { reason: result.error.reason });
  }
  return result.id;
}

export async function createRenderPipelineAsync(
  device: GPUDevice,
  descriptor: GPURenderPipelineDescriptor,
): Promise<GPURenderPipeline> {
  const result = (await callAsync(() =>
    WgpuRenderPipeline.createAsync(device[HANDLE], wire(descriptor)),
  )) as AsyncPipeline;
  return new GPURenderPipeline(INTERNAL, pipelineId(result), descriptor.label);
}
