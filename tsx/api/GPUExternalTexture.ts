import { isNativeBuffer } from "../internal/frames";
import { call, unsupported, WgpuExternalTexture } from "../internal/native";
import { HANDLE, INTERNAL, isHandled, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { GPUNativeExternalTextureDescriptor } from "../types";
import type { SpecGPUExternalTexture } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";
import { frameTexture } from "./GPUSharedTextureMemory";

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
  const { source, sourceColorSpace } = descriptor as GPUNativeExternalTextureDescriptor;
  let texture: unknown = source;
  if (isNativeBuffer(source)) {
    texture = frameTexture(device, source, sourceColorSpace);
  } else if (!isHandled(source) || Object.prototype.toString.call(source) !== "[object GPUTexture]") {
    return unsupported("importExternalTexture from this source (only a GPUTexture or a NativeBuffer)");
  }
  const { label, colorSpace, rotation, mirrored, cropOrigin, cropSize } = descriptor as GPUExternalTextureDescriptor & {
    rotation?: number;
    mirrored?: boolean;
    cropOrigin?: unknown;
    cropSize?: unknown;
  };
  const wired = wire({ label, colorSpace, rotation, mirrored, cropOrigin, cropSize, source: texture });
  const id = call(() => WgpuExternalTexture.import(device[HANDLE], wired));
  return new GPUExternalTexture(INTERNAL, id, descriptor.label);
}
