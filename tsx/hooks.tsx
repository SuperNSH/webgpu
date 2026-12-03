import { computed, signal, untracked } from "nsh";
import { surfaceVersion } from "./internal/canvasState";
import type { CanvasRef, NativeCanvas } from "./types";

export const warnIfNotHardwareAccelerated = (adapter: GPUAdapter): void => {
  if (adapter.info && adapter.info.isFallbackAdapter) {
    console.warn(
      "GPUAdapter is not hardware accelerated. This is common on Android emulators. Rendering will be slow. Some features may be unavailable.",
    );
  }
};

export type CanvasRefObject = ((canvas: CanvasRef | null) => void) & {
  current: CanvasRef | null;
};

export interface SurfaceState {
  ref: CanvasRefObject;
  readonly surface: NativeCanvas | null;
}

export interface DeviceState {
  readonly adapter: GPUAdapter | null;
  readonly device: GPUDevice | null;
}

export const useCanvasRef = (): CanvasRefObject => {
  const current = signal<CanvasRef | null>(null);
  const ref = ((canvas: CanvasRef | null) => current.set(canvas)) as CanvasRefObject;
  Object.defineProperty(ref, "current", {
    get: () => current(),
    set: (canvas: CanvasRef | null) => current.set(canvas),
    enumerable: true,
  });
  return ref;
};

export const useSurface = (): SurfaceState => {
  const ref = useCanvasRef();
  const surface = computed(() => {
    const canvas = ref.current;
    if (!canvas) return null;
    surfaceVersion(canvas);
    return untracked(() => canvas.getNativeSurface());
  });
  return {
    ref,
    get surface() {
      return surface();
    },
  };
};

export const useDevice = (adapterOptions?: GPURequestAdapterOptions, deviceDescriptor?: GPUDeviceDescriptor): DeviceState => {
  const state = signal<{ adapter: GPUAdapter; device: GPUDevice } | null>(null);
  void (async () => {
    const adapter = await navigator.gpu.requestAdapter(adapterOptions);
    if (!adapter) {
      throw new Error("No appropriate GPUAdapter found.");
    }
    warnIfNotHardwareAccelerated(adapter);
    const device = await adapter.requestDevice(deviceDescriptor);
    if (!device) {
      throw new Error("No appropriate GPUDevice found.");
    }
    state.set({ adapter, device });
  })();
  return {
    get adapter() {
      return state()?.adapter ?? null;
    },
    get device() {
      return state()?.device ?? null;
    },
  };
};
