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

function unhold(handle: bigint): void {
  call(() => WgpuNativeBuffer.unhold(handle.toString()));
}

const forgotten =
  typeof FinalizationRegistry === "function"
    ? new FinalizationRegistry<bigint>((handle) => {
        try {
          unhold(handle);
        } catch {
        }
      })
    : undefined;

export class HeldHandle {
  #handle: bigint | null;

  constructor(held: bigint) {
    this.#handle = held;
    forgotten?.register(this, held, this);
  }

  static retain(handle: bigint): HeldHandle {
    return new HeldHandle(BigInt(call(() => WgpuNativeBuffer.retain(handle.toString())) as string));
  }

  get value(): bigint {
    if (this.#handle === null) {
      throw new Error("NativeBuffer: the frame was released");
    }
    return this.#handle;
  }

  release(): void {
    const handle = this.#handle;
    if (handle === null) return;
    this.#handle = null;
    forgotten?.unregister(this);
    unhold(handle);
  }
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
