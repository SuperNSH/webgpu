import { call, WgpuDevice } from "./internal/native";
import { handleOfKind } from "./internal/object";
import { isWeb } from "./surface/web";
import type { GpuMemory } from "./types";

export const getGpuMemory = (device: GPUDevice): GpuMemory | null => {
  if (isWeb()) return null;
  const id = handleOfKind(device, "GPUDevice", "DeviceEntry");
  return call(() => WgpuDevice.getGpuMemory(id)) as GpuMemory;
};
