import { deviceFor, GPUDevice as Device } from "./api/GPUDevice";
import { GPUAdapterInfo, type AdapterInfoData } from "./api/GPUAdapterInfo";
import { call, unsupportedError, WgpuDevice } from "./internal/native";
import { INTERNAL } from "./internal/object";

export const deviceFromId = (id: number): Device => {
  if (!Number.isInteger(id) || id < 1 || id > 0xffffffff) {
    throw new TypeError(`deviceFromId: ${id} is not a device id`);
  }
  return deviceFor(id, () => {
    const info = call(() => WgpuDevice.adapterInfo(id)) as AdapterInfoData;
    return new Device(INTERNAL, id, new GPUAdapterInfo(INTERNAL, info), {}, false);
  });
};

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
