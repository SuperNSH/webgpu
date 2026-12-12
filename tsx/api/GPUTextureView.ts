import { call, WgpuTextureView } from "../internal/native";
import { HANDLE, INTERNAL, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPUTextureView } from "../types/spec";
import { U32_MAX, withIntegers } from "./GPUBuffer";
import type { GPUTexture } from "./GPUTexture";

export class GPUTextureView extends ObjectBase implements SpecGPUTextureView {
  get __brand(): "GPUTextureView" {
    return "GPUTextureView";
  }

  get [Symbol.toStringTag](): string {
    return "GPUTextureView";
  }
}

export function createView(texture: GPUTexture, descriptor?: GPUTextureViewDescriptor): GPUTextureView {
  if (descriptor === undefined) {
    return new GPUTextureView(INTERNAL, call(() => WgpuTextureView.createDefault(texture[HANDLE])), undefined);
  }
  descriptor = withIntegers(descriptor, "GPUTextureViewDescriptor", [
    ["usage", U32_MAX],
    ["baseMipLevel", U32_MAX],
    ["mipLevelCount", U32_MAX],
    ["baseArrayLayer", U32_MAX],
    ["arrayLayerCount", U32_MAX],
  ]);
  const id = call(() => WgpuTextureView.create(texture[HANDLE], wire(descriptor)));
  return new GPUTextureView(INTERNAL, id, descriptor?.label);
}
