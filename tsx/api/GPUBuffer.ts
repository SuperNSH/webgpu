import { call, callAsync, translate, Wgpu, WgpuBuffer } from "../internal/native";
import { HANDLE, INTERNAL, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPUBuffer } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";

export { enforceRange, optionalRange, U32_MAX, U64_MAX, withIntegers } from "../internal/range";
import { enforceRange, optionalRange, U32_MAX, U64_MAX, withIntegers } from "../internal/range";

interface MappedRange {
  offset: number;
  size: number;
  buffer: ArrayBuffer;
}

function detach(buffer: ArrayBuffer): void {
  const transfer = (buffer as ArrayBuffer & { transfer?: (newByteLength?: number) => ArrayBuffer }).transfer;
  if (typeof transfer === "function") {
    try {
      transfer.call(buffer, 0);
    } catch {
    }
  }
}

export class GPUBuffer extends ObjectBase implements SpecGPUBuffer {
  get __brand(): "GPUBuffer" {
    return "GPUBuffer";
  }
  readonly #device: GPUDevice;
  readonly #size: number;
  readonly #usage: number;
  #state: GPUBufferMapState;
  #writable: boolean;
  #ranges: MappedRange[] | undefined;

  constructor(token: unknown, id: number, device: GPUDevice, descriptor: GPUBufferDescriptor) {
    super(token, id, descriptor?.label);
    this.#device = device;
    this.#size = descriptor.size;
    this.#usage = descriptor.usage;
    this.#state = descriptor.mappedAtCreation ? "mapped" : "unmapped";
    this.#writable = !!descriptor.mappedAtCreation;
  }

  get size(): number {
    return this.#size;
  }

  get usage(): number {
    return this.#usage;
  }

  get mapState(): GPUBufferMapState {
    return this.#state;
  }

  async mapAsync(mode: number, offset?: number, size?: number): Promise<undefined> {
    mode = enforceRange(mode, "mapAsync mode", U32_MAX);
    offset = optionalRange(offset, "mapAsync offset");
    size = optionalRange(size, "mapAsync size");
    if (this.#state !== "unmapped") {
      throw new DOMException("mapAsync: the buffer is mapped or mapping already", "OperationError");
    }
    const ticket = call(() => WgpuBuffer.mapAsync(this[HANDLE], mode, offset, size));
    this.#state = "pending";
    try {
      await callAsync(() => Wgpu.wait(ticket));
    } catch (error) {
      if (this.#state === "pending") this.#state = "unmapped";
      this.#device.drainErrors();
      throw error;
    }
    this.#device.drainErrors();
    if (this.#state !== "pending") {
      throw new DOMException("mapAsync: the buffer was unmapped first", "AbortError");
    }
    this.#state = "mapped";
    this.#writable = (mode & 0x2) !== 0;
    return undefined;
  }

  getMappedRange(offset?: number, size?: number): ArrayBuffer {
    if (this.#state !== "mapped") {
      throw new DOMException("getMappedRange: the buffer is not mapped", "OperationError");
    }
    const start = optionalRange(offset, "getMappedRange offset") ?? 0;
    size = optionalRange(size, "getMappedRange size");
    let bytes: Uint8Array;
    try {
      bytes = WgpuBuffer.getMappedRange(this[HANDLE], start, size);
    } catch (error) {
      throw translate(error);
    }
    const end = start + bytes.byteLength;
    const ranges = this.#ranges;
    if (ranges !== undefined) {
      for (let i = 0; i < ranges.length; i++) {
        const r = ranges[i];
        if (start < r.offset + r.size && r.offset < end) {
          throw new DOMException("getMappedRange: the range overlaps one already given out", "OperationError");
        }
      }
    }
    const buffer =
      bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
        ? (bytes.buffer as ArrayBuffer)
        : (bytes.slice().buffer as ArrayBuffer);
    const entry = { offset: start, size: bytes.byteLength, buffer };
    if (ranges === undefined) this.#ranges = [entry];
    else ranges.push(entry);
    return buffer;
  }

  unmap(): undefined {
    const ranges = this.#ranges;
    if (ranges !== undefined && ranges.length > 0) {
      if (this.#state === "mapped" && this.#writable) {
        for (let i = 0; i < ranges.length; i++) {
          const range = ranges[i];
          if (range.buffer.byteLength === range.size && range.size > 0) {
            try {
              WgpuBuffer.writeMapped(this[HANDLE], range.offset, range.buffer);
            } catch (error) {
              ranges.length = 0;
              throw translate(error);
            }
          }
        }
      }
      for (let i = 0; i < ranges.length; i++) detach(ranges[i].buffer);
      ranges.length = 0;
    }
    try {
      WgpuBuffer.unmap(this[HANDLE]);
    } catch (error) {
      throw translate(error);
    }
    this.#state = "unmapped";
    this.#writable = false;
    return undefined;
  }

  destroy(): undefined {
    if (this.#state !== "unmapped") this.unmap();
    try {
      WgpuBuffer.destroy(this[HANDLE]);
    } catch (error) {
      throw translate(error);
    }
    return undefined;
  }

  get [Symbol.toStringTag](): string {
    return "GPUBuffer";
  }
}

export function createBuffer(device: GPUDevice, descriptor: GPUBufferDescriptor): GPUBuffer {
  if (descriptor === undefined || descriptor === null) throw new TypeError("createBuffer: a descriptor is required");
  descriptor = withIntegers(descriptor, "GPUBufferDescriptor", [
    ["size", U64_MAX],
    ["usage", U32_MAX],
  ]);
  if (descriptor.size === undefined) enforceRange(descriptor.size, "GPUBufferDescriptor.size");
  if (descriptor.usage === undefined) enforceRange(descriptor.usage, "GPUBufferDescriptor.usage", U32_MAX);
  const { size, usage, mappedAtCreation, label } = descriptor;
  const plain =
    (mappedAtCreation === undefined || typeof mappedAtCreation === "boolean") &&
    (label === undefined || typeof label === "string");
  const id = plain
    ? call(() => WgpuBuffer.createPlain(device[HANDLE], size, usage, mappedAtCreation === true, label))
    : call(() => WgpuBuffer.create(device[HANDLE], wire(descriptor)));
  return new GPUBuffer(INTERNAL, id, device, descriptor);
}
