import { HeldHandle } from "./internal/frames";
import { call, unsupportedError, WgpuNativeBuffer } from "./internal/native";
import type {
  CreateNativeBufferFromPointerOptions,
  CreateNativeBufferOptions,
  CreateTestVideoPlayerOptions,
  NativeBuffer,
  NativeBufferPixelFormat,
  VideoPlayer,
} from "./types";

const BUFFER_FORMATS: Partial<Record<string, NativeBufferPixelFormat>> = {
  rgba8unorm: "rgba8",
  bgra8unorm: "bgra8",
  rgba16float: "rgbaf16",
};

const RED_Y = 63;
const RED_CB = 102;
const RED_CR = 240;
const GREEN_Y = 173;
const GREEN_CB = 42;
const GREEN_CR = 26;

class HeldNativeBuffer implements NativeBuffer {
  readonly #reference: HeldHandle;
  readonly width: number;
  readonly height: number;
  readonly pixelFormat: NativeBufferPixelFormat;
  readonly acquireFenceFd: bigint | null = null;

  constructor(held: bigint, width: number, height: number, pixelFormat: NativeBufferPixelFormat) {
    this.#reference = new HeldHandle(held);
    this.width = width;
    this.height = height;
    this.pixelFormat = pixelFormat;
  }

  get handle(): bigint {
    return this.#reference.value;
  }

  release(): void {
    this.#reference.release();
  }

  get [Symbol.toStringTag](): string {
    return "NativeBuffer";
  }
}

class MemoryNativeBuffer implements NativeBuffer {
  readonly handle = 0n;
  readonly width: number;
  readonly height: number;
  readonly pixelFormat: NativeBufferPixelFormat;
  readonly acquireFenceFd: bigint | null = null;
  #planes: Uint8Array[] | null;

  constructor(width: number, height: number, pixelFormat: NativeBufferPixelFormat, planes: Uint8Array[]) {
    this.width = width;
    this.height = height;
    this.pixelFormat = pixelFormat;
    this.#planes = planes;
  }

  plane(index = 0): Uint8Array {
    if (this.#planes === null) {
      throw new Error("NativeBuffer: the frame was released");
    }
    const plane = this.#planes[index];
    if (plane === undefined) {
      throw new RangeError(`NativeBuffer: no plane ${index} in a ${this.pixelFormat} frame`);
    }
    return plane;
  }

  release(): void {
    this.#planes = null;
  }

  get [Symbol.toStringTag](): string {
    return "NativeBuffer";
  }
}

function checkSize(name: string, width: number, height: number): void {
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 1 || height < 1 || width > 16384 || height > 16384) {
    throw new RangeError(`${name}: the width and height must be integers from 1 to 16384, got ${width}x${height}`);
  }
}

function bgraTestPattern(width: number, height: number): Uint8Array {
  const bytes = new Uint8Array(width * height * 4);
  const wMax = Math.max(width - 1, 1);
  const hMax = Math.max(height - 1, 1);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const at = (y * width + x) * 4;
      bytes[at] = (x + y) & 0x20 ? 220 : 30;
      bytes[at + 1] = Math.floor((y * 255) / hMax);
      bytes[at + 2] = Math.floor((x * 255) / wMax);
      bytes[at + 3] = 0xff;
    }
  }
  return bytes;
}

function nv12TestPattern(width: number, height: number): Uint8Array[] {
  const luma = new Uint8Array(width * height);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      luma[y * width + x] = x < Math.floor(width / 2) ? RED_Y : GREEN_Y;
    }
  }
  const chromaWidth = Math.ceil(width / 2);
  const chromaHeight = Math.ceil(height / 2);
  const chroma = new Uint8Array(chromaWidth * chromaHeight * 2);
  for (let y = 0; y < chromaHeight; y++) {
    for (let x = 0; x < chromaWidth; x++) {
      const red = x < Math.floor(chromaWidth / 2);
      const at = (y * chromaWidth + x) * 2;
      chroma[at] = red ? RED_CB : GREEN_CB;
      chroma[at + 1] = red ? RED_CR : GREEN_CR;
    }
  }
  return [luma, chroma];
}

export const createTestVideoPlayer = (source: string, options?: CreateTestVideoPlayerOptions): VideoPlayer => {
  void [source, options];
  throw unsupportedError(
    "createTestVideoPlayer is unavailable: nsh-webgpu has no platform video decoder (AVPlayer, MediaCodec, Media Foundation, GStreamer)",
  );
};

export const createNativeBufferFromPointer = (
  pointer: bigint,
  options?: CreateNativeBufferFromPointerOptions,
): NativeBuffer => {
  const made = call(() => WgpuNativeBuffer.hold(pointer.toString())) as {
    width: number;
    height: number;
    pixelFormat: NativeBufferPixelFormat;
  };
  const buffer = new HeldNativeBuffer(pointer, made.width, made.height, made.pixelFormat);
  const { primaries, transfer } = options?.colorSpace ?? {};
  if (primaries === "display-p3" || primaries === "rec2020" || transfer === "hlg" || transfer === "pq") {
    buffer.release();
    throw unsupportedError("createNativeBufferFromPointer with a wide-gamut or HDR colorSpace: frames are read as sRGB");
  }
  return buffer;
};

export const createTestVideoFrame = (width: number, height: number): NativeBuffer =>
  testVideoFrame(width, height, "bgra8");

export const testVideoFrame = (
  width: number,
  height: number,
  pixelFormat: NativeBufferPixelFormat = "bgra8",
): NativeBuffer & { plane(index?: number): Uint8Array } => {
  checkSize("createTestVideoFrame", width, height);
  if (pixelFormat === "nv12") {
    return new MemoryNativeBuffer(width, height, "nv12", nv12TestPattern(width, height));
  }
  return new MemoryNativeBuffer(width, height, "bgra8", [bgraTestPattern(width, height)]);
};

export const createNativeBuffer = (width: number, height: number, options?: CreateNativeBufferOptions): NativeBuffer => {
  checkSize("createNativeBuffer", width, height);
  const format = options?.format ?? "bgra8unorm";
  const pixelFormat = BUFFER_FORMATS[format];
  if (pixelFormat === undefined) {
    throw new TypeError(`createNativeBuffer: '${format}' is not rgba8unorm, bgra8unorm or rgba16float`);
  }
  const bytes = width * height * (pixelFormat === "rgbaf16" ? 8 : 4);
  return new MemoryNativeBuffer(width, height, pixelFormat, [new Uint8Array(bytes)]);
};
