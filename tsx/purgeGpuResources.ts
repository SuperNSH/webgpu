import { Wgpu } from "./internal/native";
import { isWeb } from "./surface/web";

export const purgeGpuResources = (): void => {
  if (isWeb()) return;
  Wgpu.purgeGpuResources();
};
