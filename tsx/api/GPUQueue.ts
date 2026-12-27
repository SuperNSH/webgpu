import { ImageBitmap } from "../imageBitmap";
import {
  call,
  callAsync,
  translate,
  unsupported,
  unsupportedError,
  Wgpu,
  WgpuImageBitmap,
  WgpuQueue,
} from "../internal/native";
import { isNativeBuffer } from "../internal/frames";
import { HANDLE, handleOf, internal } from "../internal/object";
import { enforceRange, U64_MAX } from "../internal/range";
import { wire } from "../internal/wire";
import type { SpecGPUQueue } from "../types/spec";
import type {
  GPUCopyExternalNativeFrameSourceInfo,
  GPUDrawElementImageDestination,
  GPUDrawElementImageSource,
} from "../types";
import type { GPUBuffer } from "./GPUBuffer";
import type { GPUCommandBuffer } from "./GPUCommandBuffer";
import type { GPUDevice } from "./GPUDevice";
import { framePixels } from "./GPUSharedTextureMemory";

const HAS_SAB = typeof SharedArrayBuffer === "function";

function u64(value: unknown, name: string): number {
  return enforceRange(value, name, U64_MAX);
}

export function bytesOf(
  data: GPUAllowSharedBufferSource,
  dataOffset: number | undefined,
  size: number | undefined,
  what = "writeBuffer",
): ArrayBuffer | ArrayBufferView {
  const view = ArrayBuffer.isView(data);
  if (dataOffset === undefined && size === undefined) {
    if (view || data instanceof ArrayBuffer) return data;
    if (HAS_SAB && data instanceof SharedArrayBuffer) return new Uint8Array(data);
    throw new TypeError(`${what}: data must be an ArrayBuffer or an ArrayBufferView`);
  }
  if (!view && !(data instanceof ArrayBuffer) && !(HAS_SAB && data instanceof SharedArrayBuffer)) {
    throw new TypeError(`${what}: data must be an ArrayBuffer or an ArrayBufferView`);
  }
  const buffer = view ? data.buffer : (data as ArrayBuffer);
  const base = view ? data.byteOffset : 0;
  const byteLength = view ? data.byteLength : (data as ArrayBuffer).byteLength;
  const elementSize = view ? ((data as { BYTES_PER_ELEMENT?: number }).BYTES_PER_ELEMENT ?? 1) : 1;
  const elements = byteLength / elementSize;
  const offset = dataOffset === undefined ? 0 : u64(dataOffset, "dataOffset");
  if (offset > elements) {
    throw new DOMException(`${what}: dataOffset ${offset} is past data's ${elements} elements`, "OperationError");
  }
  const count = size === undefined ? elements - offset : u64(size, "size");
  if (offset + count > elements) {
    throw new DOMException(
      `${what}: [${offset}, ${offset + count}) is outside data's ${elements} elements`,
      "OperationError",
    );
  }
  return new Uint8Array(buffer as ArrayBuffer, base + offset * elementSize, count * elementSize);
}

export class GPUQueue implements SpecGPUQueue {
  declare readonly __brand: "GPUQueue";
  label: string;
  readonly #device: GPUDevice;

  constructor(token: unknown, device: GPUDevice, label: string | undefined) {
    internal(token);
    this.#device = device;
    this.label = label ?? "";
  }

  submit(commandBuffers: Iterable<GPUCommandBuffer>): undefined {
    let ids: number[];
    if (Array.isArray(commandBuffers)) {
      ids = new Array<number>(commandBuffers.length);
      for (let i = 0; i < commandBuffers.length; i++) {
        ids[i] = handleOf(commandBuffers[i], "GPUCommandBuffer");
      }
    } else {
      ids = Array.from(commandBuffers, (cb) => handleOf(cb, "GPUCommandBuffer"));
    }
    try {
      WgpuQueue.submit(this.#device[HANDLE], ids);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  async onSubmittedWorkDone(): Promise<undefined> {
    const ticket = call(() => WgpuQueue.onSubmittedWorkDone(this.#device[HANDLE]));
    await callAsync(() => Wgpu.wait(ticket));
    this.#device.drainErrors();
    return undefined;
  }

  writeBuffer(
    buffer: GPUBuffer,
    bufferOffset: number,
    data: GPUAllowSharedBufferSource,
    dataOffset?: number,
    size?: number,
  ): undefined {
    const target = handleOf(buffer, "GPUBuffer");
    const offset = u64(bufferOffset, "bufferOffset");
    const bytes = bytesOf(data, dataOffset, size);
    if (bytes.byteLength % 4 !== 0) {
      throw new DOMException(`writeBuffer: ${bytes.byteLength} bytes is not a multiple of 4`, "OperationError");
    }
    try {
      WgpuQueue.writeBuffer(this.#device[HANDLE], target, offset, bytes);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  writeTexture(
    destination: GPUTexelCopyTextureInfo,
    data: GPUAllowSharedBufferSource,
    dataLayout: GPUTexelCopyBufferLayout,
    size: GPUExtent3DStrict,
  ): undefined {
    const bytes = bytesOf(data, undefined, undefined, "writeTexture");
    call(() =>
      WgpuQueue.writeTexture(this.#device[HANDLE], wire(destination), bytes, wire(dataLayout), wire(size)),
    );
    return undefined;
  }

  drawElementImageToTexture(
    _source: GPUDrawElementImageSource,
    _destination: GPUDrawElementImageDestination,
  ): Promise<void> {
    return Promise.reject(
      unsupportedError("GPUQueue.drawElementImageToTexture is not supported by nsh-webgpu (see docs/parity.md)"),
    );
  }

  copyExternalImageToTexture(
    source: GPUCopyExternalImageSourceInfo | GPUCopyExternalNativeFrameSourceInfo,
    destination: GPUCopyExternalImageDestInfo,
    copySize: GPUExtent3DStrict,
  ): undefined {
    const image = source.source as unknown;
    let bitmap: number;
    let temporary = false;
    if (image instanceof ImageBitmap) {
      const id = ImageBitmap.handleOf(image);
      if (id === null) {
        throw new DOMException("copyExternalImageToTexture: the ImageBitmap is closed", "InvalidStateError");
      }
      bitmap = id;
    } else if (
      typeof image === "object" &&
      image !== null &&
      ArrayBuffer.isView((image as ImageData).data) &&
      typeof (image as ImageData).width === "number"
    ) {
      const data = (image as ImageData).data;
      const pixels = new Uint8Array(data.buffer as ArrayBuffer, data.byteOffset, data.byteLength);
      const made = call(() =>
        WgpuImageBitmap.fromPixels(pixels, (image as ImageData).width, (image as ImageData).height, {
          premultiplyAlpha: "none",
        }),
      ) as { id: number };
      bitmap = made.id;
      temporary = true;
    } else if (isNativeBuffer(image)) {
      const { rotation, mirrored } = source as GPUCopyExternalNativeFrameSourceInfo;
      const frame = framePixels(this.#device, image, { rotation, mirrored });
      const made = call(() =>
        WgpuImageBitmap.fromPixels(frame.data, frame.width, frame.height, { premultiplyAlpha: "none" }),
      ) as { id: number };
      bitmap = made.id;
      temporary = true;
    } else {
      return unsupported("copyExternalImageToTexture from this source (only ImageBitmap, ImageData and NativeBuffer)");
    }
    try {
      const info = { origin: source.origin, flipY: source.flipY, bitmap };
      call(() =>
        WgpuQueue.copyExternalImageToTexture(this.#device[HANDLE], wire(info), wire(destination), wire(copySize)),
      );
    } finally {
      if (temporary) WgpuImageBitmap.close(bitmap);
    }
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPUQueue";
  }
}
