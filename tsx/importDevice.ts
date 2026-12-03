import { unsupportedError } from "./internal/native";

export const importDevice = (pointer: bigint): GPUDevice => {
  void pointer;
  throw unsupportedError(
    "importDevice is unavailable: it wraps a Dawn WGPUDevice*, and nsh-webgpu runs on wgpu, which cannot adopt a Dawn device",
  );
};

export const adoptTexture = (pointer: bigint): GPUTexture => {
  void pointer;
  throw unsupportedError(
    "adoptTexture is unavailable: it adopts a Dawn WGPUTexture*, and nsh-webgpu runs on wgpu, which cannot adopt a Dawn texture",
  );
};
