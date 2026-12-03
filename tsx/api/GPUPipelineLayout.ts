import { call, WgpuPipelineLayout } from "../internal/native";
import { HANDLE, INTERNAL, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPUPipelineLayout } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";

export class GPUPipelineLayout extends ObjectBase implements SpecGPUPipelineLayout {
  get __brand(): "GPUPipelineLayout" {
    return "GPUPipelineLayout";
  }

  get [Symbol.toStringTag](): string {
    return "GPUPipelineLayout";
  }
}

export function createPipelineLayout(device: GPUDevice, descriptor: GPUPipelineLayoutDescriptor): GPUPipelineLayout {
  if (descriptor === undefined || descriptor === null) {
    throw new TypeError("createPipelineLayout: a descriptor is required");
  }
  const bindGroupLayouts = Array.from(descriptor.bindGroupLayouts ?? [], (layout) => layout ?? null);
  const id = call(() =>
    WgpuPipelineLayout.create(device[HANDLE], wire({ ...descriptor, bindGroupLayouts })),
  );
  return new GPUPipelineLayout(INTERNAL, id, descriptor.label);
}
