import { call, WgpuNativeBuffer } from "./native";
import { wire } from "./wire";
import type { NativeBuffer, NativeBufferColorSpace } from "../types";

export interface MemoryFrame extends NativeBuffer {
  plane(index?: number): Uint8Array;
}

export interface FrameOptions {
  colorSpace?: NativeBufferColorSpace;
  rotation?: number;
  mirrored?: boolean;
}

export interface Pixels {
  data: Uint8Array;
  width: number;
  height: number;
}

export function isNativeBuffer(value: unknown): value is NativeBuffer {
  if (typeof value !== "object" || value === null) return false;
  const buffer = value as Partial<NativeBuffer>;
  return (
    typeof buffer.handle === "bigint" &&
    typeof buffer.width === "number" &&
    typeof buffer.height === "number" &&
    typeof buffer.pixelFormat === "string"
  );
}

export function isMemoryFrame(buffer: NativeBuffer): buffer is MemoryFrame {
  return typeof (buffer as Partial<MemoryFrame>).plane === "function";
}

export function frameBytes(frame: MemoryFrame): Uint8Array {
  if (frame.pixelFormat !== "nv12") return frame.plane(0);
  const luma = frame.plane(0);
  const chroma = frame.plane(1);
  const bytes = new Uint8Array(luma.length + chroma.length);
  bytes.set(luma);
  bytes.set(chroma, luma.length);
  return bytes;
}

export function rgbaPixels(
  data: Uint8Array,
  format: string,
  width: number,
  height: number,
  options: FrameOptions,
): Pixels {
  const out = call(() => WgpuNativeBuffer.frame(data, format, width, height, wire(options)));
  const turned = options.rotation === 90 || options.rotation === 270;
  return {
    data: new Uint8Array(out as ArrayBuffer),
    width: turned ? height : width,
    height: turned ? width : height,
  };
}

export function memoryPixels(frame: MemoryFrame, options: FrameOptions = {}): Pixels {
  return rgbaPixels(frameBytes(frame), frame.pixelFormat, frame.width, frame.height, options);
}
