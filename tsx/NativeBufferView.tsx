import { cleanup, type JSX, signal, type ViewProps } from "nsh";
import { unsupportedError } from "./internal/native";
import { isWeb } from "./surface/web";
import { WebNativeBufferView } from "./surface/webBuffer";
import type { GPUSharedFenceState, NativeBuffer } from "./types";

export type NativeBufferResizeMode = "stretch" | "contain" | "cover" | "topLeft";

export interface NativeBufferPixelSize {
  width: number;
  height: number;
}

export interface NativeBufferViewRef {
  readonly viewId: number;
  present(frame: NativeBuffer | CanvasImageSource, done?: { fences: GPUSharedFenceState[] } | null): void;
}

export interface NativeBufferViewProps extends Omit<ViewProps, "ref"> {
  resizeMode?: NativeBufferResizeMode;
  onPixelSizeChange?: (size: NativeBufferPixelSize) => void;
  ref?: (view: NativeBufferViewRef) => void;
}

export const NativeBufferView = (props: NativeBufferViewProps): JSX.Element => {
  if (isWeb()) return WebNativeBufferView(props);
  throw unsupportedError(
    "NativeBufferView is unavailable: nsh-webgpu has no native view that displays an IOSurface or AHardwareBuffer, and no way to make one (createNativeBuffer)",
  );
};

export interface NativeBufferSizeState {
  readonly size: NativeBufferPixelSize | null;
  onPixelSizeChange: (next: NativeBufferPixelSize) => void;
}

export const useNativeBufferSize = (debounceMs = 150): NativeBufferSizeState => {
  const size = signal<NativeBufferPixelSize | null>(null);
  let current: NativeBufferPixelSize | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const onPixelSizeChange = (next: NativeBufferPixelSize) => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    const settle = () => {
      timer = null;
      const previous = current;
      if (previous === null || previous.width !== next.width || previous.height !== next.height) {
        current = next;
        size.set(next);
      }
    };
    if (current === null || debounceMs <= 0) {
      settle();
    } else {
      timer = setTimeout(settle, debounceMs);
    }
  };

  cleanup(() => {
    if (timer !== null) {
      clearTimeout(timer);
    }
  });

  return {
    get size() {
      return size();
    },
    onPixelSizeChange,
  };
};
