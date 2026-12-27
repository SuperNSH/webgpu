import {
  type FrameOptions,
  HeldHandle,
  isMemoryFrame,
  type MemoryFrame,
  memoryPixels,
  type Pixels,
  rgbaPixels,
} from "../internal/frames";
import { call, unsupported, WgpuNativeBuffer } from "../internal/native";
import { HANDLE } from "../internal/object";
import { wire } from "../internal/wire";
import type {
  GPUSharedFenceState,
  GPUSharedTextureMemory,
  GPUSharedTextureMemoryDescriptor,
  GPUSharedTextureMemoryEndAccessState,
  NativeBuffer,
  NativeBufferColorSpace,
} from "../types";
import type { GPUDevice } from "./GPUDevice";
import { createTexture, type GPUTexture, wrapTexture } from "./GPUTexture";

const COPY_SRC = 0x01;
const COPY_DST = 0x02;
const TEXTURE_BINDING = 0x04;
const RENDER_ATTACHMENT = 0x10;

const MEMORY_FORMATS: Partial<Record<string, GPUTextureFormat>> = {
  bgra8: "bgra8unorm",
  rgba8: "rgba8unorm",
  rgbaf16: "rgba16float",
};

interface Imported {
  id: number;
  width: number;
  height: number;
  format: GPUTextureFormat;
  usage: number;
}

export function importHandle(device: GPUDevice, handle: bigint, descriptor?: GPUTextureDescriptor): GPUTexture {
  const made = call(() =>
    WgpuNativeBuffer.importHandle(device[HANDLE], handle.toString(), wire(descriptor ?? {})),
  ) as Imported;
  return wrapTexture(device, made.id, {
    label: descriptor?.label,
    size: [made.width, made.height],
    format: made.format,
    usage: made.usage,
  });
}

function uploaded(device: GPUDevice, pixels: Pixels): GPUTexture {
  const size: [number, number] = [pixels.width, pixels.height];
  const texture = createTexture(device, {
    size,
    format: "rgba8unorm",
    usage: TEXTURE_BINDING | COPY_SRC | COPY_DST,
  });
  device.queue.writeTexture(
    { texture },
    pixels.data as Uint8Array<ArrayBuffer>,
    { bytesPerRow: pixels.width * 4 },
    size,
  );
  return texture;
}

export function frameTexture(device: GPUDevice, buffer: NativeBuffer, colorSpace?: NativeBufferColorSpace): GPUTexture {
  return isMemoryFrame(buffer)
    ? uploaded(device, memoryPixels(buffer, { colorSpace }))
    : importHandle(device, buffer.handle);
}

export function framePixels(device: GPUDevice, buffer: NativeBuffer, options: FrameOptions): Pixels {
  if (isMemoryFrame(buffer)) return memoryPixels(buffer, options);
  const texture = importHandle(device, buffer.handle);
  const bytes = call(() => WgpuNativeBuffer.read(device[HANDLE], texture[HANDLE]));
  return rgbaPixels(new Uint8Array(bytes as ArrayBuffer), texture.format, texture.width, texture.height, options);
}

class SharedTextureMemory implements GPUSharedTextureMemory {
  declare readonly __brand: "GPUSharedTextureMemory";
  label: string;
  readonly #device: GPUDevice;
  readonly #frame: MemoryFrame | null;
  readonly #reference: HeldHandle | null;
  #pixels: Uint8Array | null;
  readonly #textures = new Set<GPUTexture>();
  readonly #open = new Set<GPUTexture>();
  #destroyed = false;

  constructor(device: GPUDevice, frame: MemoryFrame | null, reference: HeldHandle | null, label: string) {
    this.#device = device;
    this.#frame = frame;
    this.#reference = reference;
    this.#pixels = frame !== null && MEMORY_FORMATS[frame.pixelFormat] !== undefined ? frame.plane(0) : null;
    this.label = label;
  }

  createTexture(descriptor?: GPUTextureDescriptor): GPUTexture {
    if (this.#destroyed) {
      throw new DOMException("createTexture: the shared texture memory is destroyed", "OperationError");
    }
    const texture =
      this.#reference === null
        ? this.#copied(descriptor)
        : importHandle(this.#device, this.#reference.value, descriptor);
    this.#textures.add(texture);
    return texture;
  }

  #copied(descriptor?: GPUTextureDescriptor): GPUTexture {
    const { width, height, pixelFormat } = this.#frame as MemoryFrame;
    const format = MEMORY_FORMATS[pixelFormat];
    if (format === undefined) return unsupported(`a shared texture from a ${pixelFormat} buffer`);
    return createTexture(this.#device, {
      label: descriptor?.label,
      size: [width, height],
      format,
      usage: (descriptor?.usage ?? TEXTURE_BINDING | RENDER_ATTACHMENT) | COPY_SRC | COPY_DST,
    });
  }

  #mine(texture: GPUTexture): void {
    if (!this.#textures.has(texture)) {
      throw new DOMException("the texture was not made by this shared texture memory", "OperationError");
    }
  }

  beginAccess(texture: GPUTexture, initialized: boolean, fences?: GPUSharedFenceState[]): void {
    this.#mine(texture);
    if (fences !== undefined && fences.length > 0) return unsupported("shared fences");
    if (this.#open.has(texture)) {
      throw new DOMException("beginAccess: the texture is already being accessed", "OperationError");
    }
    const frame = this.#frame;
    const pixels = this.#pixels;
    if (initialized && frame !== null && pixels !== null) {
      this.#device.queue.writeTexture(
        { texture },
        pixels as Uint8Array<ArrayBuffer>,
        { bytesPerRow: pixels.length / frame.height },
        [frame.width, frame.height],
      );
    }
    this.#open.add(texture);
  }

  endAccess(texture: GPUTexture): GPUSharedTextureMemoryEndAccessState {
    this.#mine(texture);
    if (!this.#open.delete(texture)) {
      throw new DOMException("endAccess: beginAccess was not called for this texture", "OperationError");
    }
    if (this.#pixels !== null) {
      const bytes = call(() => WgpuNativeBuffer.read(this.#device[HANDLE], texture[HANDLE]));
      this.#pixels.set(new Uint8Array(bytes as ArrayBuffer));
    }
    return { initialized: true, fences: [] };
  }

  destroy(): void {
    this.#destroyed = true;
    for (const texture of this.#textures) texture.destroy();
    this.#textures.clear();
    this.#open.clear();
    this.#pixels = null;
    this.#reference?.release();
  }

  get [Symbol.toStringTag](): string {
    return "GPUSharedTextureMemory";
  }
}

export function importSharedTextureMemory(
  device: GPUDevice,
  descriptor: GPUSharedTextureMemoryDescriptor,
): GPUSharedTextureMemory {
  const source = descriptor.source;
  const label = descriptor.label ?? "";
  if (source !== undefined && isMemoryFrame(source)) return new SharedTextureMemory(device, source, null, label);
  const handle = descriptor.handle ?? source?.handle;
  if (handle === undefined || handle === 0n) {
    throw new TypeError("importSharedTextureMemory: a NativeBuffer or a native handle is required");
  }
  if (!call(() => WgpuNativeBuffer.supportsHandles())) {
    return unsupported("importSharedTextureMemory from a native handle on this platform");
  }
  return new SharedTextureMemory(device, null, HeldHandle.retain(handle), label);
}
