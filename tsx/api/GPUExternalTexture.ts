import { call, unsupported, WgpuExternalTexture } from "../internal/native";
import { HANDLE, INTERNAL, isHandled, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { GPUNativeExternalTextureDescriptor } from "../types";
import type { SpecGPUExternalTexture } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";

export class GPUExternalTexture extends ObjectBase implements SpecGPUExternalTexture {
  declare readonly __brand: "GPUExternalTexture";

  destroy(): void {
    call(() => WgpuExternalTexture.destroy(this[HANDLE]));
  }

  get [Symbol.toStringTag](): string {
    return "GPUExternalTexture";
  }
}

export function importExternalTexture(
  device: GPUDevice,
  descriptor: GPUExternalTextureDescriptor | GPUNativeExternalTextureDescriptor,
): GPUExternalTexture {
  const source = (descriptor as { source: unknown }).source;
  if (!isHandled(source) || Object.prototype.toString.call(source) !== "[object GPUTexture]") {
    return unsupported("importExternalTexture from this source (only a GPUTexture)");
  }
  const id = call(() => WgpuExternalTexture.import(device[HANDLE], wire(descriptor)));
  return new GPUExternalTexture(INTERNAL, id, descriptor.label);
}
