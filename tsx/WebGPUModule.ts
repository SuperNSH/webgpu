import { installWebGPU } from "./install";

export interface Spec {
  install: () => boolean;
}

export const WebGPUModule: Spec = {
  install(): boolean {
    installWebGPU();
    return true;
  },
};
