import { enforceRange, U32_MAX } from "./range";

export const OP = {
  setPipeline: 0,
  setBindGroup: 1,
  setVertexBuffer: 2,
  setIndexBuffer: 3,
  draw: 4,
  drawIndexed: 5,
  drawIndirect: 6,
  drawIndexedIndirect: 7,
  setViewport: 8,
  setScissorRect: 9,
  setStencilReference: 10,
  dispatchWorkgroups: 11,
  dispatchWorkgroupsIndirect: 12,
  setBlendConstant: 13,
  beginOcclusionQuery: 14,
  endOcclusionQuery: 15,
  popDebugGroup: 16,
  executeBundles: 17,
} as const;

export const BATCH: unique symbol = Symbol("nsh-webgpu.batch");

export function opt(value: number | null | undefined): number {
  return value === undefined || value === null ? Number.NaN : value;
}

interface BatchBacking {
  buffer: Float64Array;
  held: unknown[];
}

const POOL_MAX_SIZE = 4;
const POOL_MAX_FLOATS = 16_384;
const EMPTY_BUFFER = new Float64Array(0);
const EMPTY_HELD: unknown[] = [];
const backingPool: BatchBacking[] = [];

function acquireBacking(): BatchBacking {
  return backingPool.pop() ?? { buffer: new Float64Array(64), held: [] };
}

function releaseBacking(backing: BatchBacking): void {
  backing.held.length = 0;
  if (backing.buffer.length <= POOL_MAX_FLOATS && backingPool.length < POOL_MAX_SIZE) {
    backingPool.push(backing);
  }
}

export class CommandBatch {
  ended = false;
  private backing: BatchBacking | null;
  private buffer: Float64Array;
  len = 0;
  private held: unknown[];

  constructor() {
    const backing = acquireBacking();
    this.backing = backing;
    this.buffer = backing.buffer;
    this.held = backing.held;
  }

  private ensure(extra: number): void {
    const needed = this.len + extra;
    if (needed <= this.buffer.length) return;
    let size = this.buffer.length > 0 ? this.buffer.length * 2 : 64;
    while (size < needed) size *= 2;
    const next = new Float64Array(size);
    next.set(this.buffer);
    this.buffer = next;
    if (this.backing !== null) this.backing.buffer = next;
  }

  hold(object: unknown): void {
    this.held.push(object);
  }

  push1(a: number): void {
    this.ensure(1);
    this.buffer[this.len++] = a;
  }

  push2(a: number, b: number): void {
    this.ensure(2);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    this.len = i;
  }

  push3(a: number, b: number, c: number): void {
    this.ensure(3);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    buf[i++] = c;
    this.len = i;
  }

  push4(a: number, b: number, c: number, d: number): void {
    this.ensure(4);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    buf[i++] = c;
    buf[i++] = d;
    this.len = i;
  }

  push5(a: number, b: number, c: number, d: number, e: number): void {
    this.ensure(5);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    buf[i++] = c;
    buf[i++] = d;
    buf[i++] = e;
    this.len = i;
  }

  push6(a: number, b: number, c: number, d: number, e: number, f: number): void {
    this.ensure(6);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    buf[i++] = c;
    buf[i++] = d;
    buf[i++] = e;
    buf[i++] = f;
    this.len = i;
  }

  push7(a: number, b: number, c: number, d: number, e: number, f: number, g: number): void {
    this.ensure(7);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = a;
    buf[i++] = b;
    buf[i++] = c;
    buf[i++] = d;
    buf[i++] = e;
    buf[i++] = f;
    buf[i++] = g;
    this.len = i;
  }

  offsets(offsets: ArrayLike<number>): void {
    const n = offsets.length;
    this.ensure(1 + n);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = n;
    for (let j = 0; j < n; j++) buf[i++] = offsets[j];
    this.len = i;
  }

  offsetsNone(): void {
    this.ensure(1);
    this.buffer[this.len++] = 0;
  }

  offsetsSlice(data: Uint32Array, start: number, len: number): void {
    this.ensure(1 + len);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = len;
    const end = start + len;
    for (let j = start; j < end; j++) buf[i++] = data[j];
    this.len = i;
  }

  offsetsIterable(iter: Iterable<number>): number {
    const countIndex = this.len;
    this.ensure(1);
    this.len = countIndex + 1;
    let n = 0;
    if (Array.isArray(iter)) {
      const len = iter.length;
      this.ensure(len);
      const buf = this.buffer;
      let i = this.len;
      for (let j = 0; j < len; j++) {
        const value = iter[j];
        if (typeof value === "number" && (value >>> 0) === value) {
          buf[i++] = value === 0 ? 0 : value;
        } else {
          this.len = countIndex;
          buf[i++] = enforceRange(value, `dynamicOffsets[${j}]`, U32_MAX);
        }
      }
      this.len = i;
      n = len;
    } else {
      for (const value of iter) {
        this.ensure(1);
        if (typeof value === "number" && (value >>> 0) === value) {
          this.buffer[this.len++] = value === 0 ? 0 : value;
        } else {
          const idx = n;
          this.len = countIndex;
          const valid = enforceRange(value, `dynamicOffsets[${idx}]`, U32_MAX);
          this.len = countIndex + 1 + idx;
          this.buffer[this.len++] = valid;
        }
        n++;
      }
    }
    this.buffer[countIndex] = n;
    return n;
  }

  offsetsEqual(dataStart: number, len: number, cached: number[]): boolean {
    const buf = this.buffer;
    for (let j = 0; j < len; j++) {
      if (buf[dataStart + j] !== cached[j]) return false;
    }
    return true;
  }

  copyOffsets(dataStart: number, len: number, cached: number[]): void {
    const buf = this.buffer;
    for (let j = 0; j < len; j++) {
      cached[j] = buf[dataStart + j];
    }
    cached.length = len;
  }

  take(): Float64Array {
    // why: nsh-js copies this Float64Array subarray synchronously in JsIn::as_buffer() before returning, so reusing the backing buffer is safe.
    const out = this.buffer.subarray(0, this.len);
    this.len = 0;
    this.held.length = 0;
    return out;
  }

  recycle(): void {
    this.len = 0;
    this.held.length = 0;
    const backing = this.backing;
    if (backing === null) return;
    this.backing = null;
    this.buffer = EMPTY_BUFFER;
    this.held = EMPTY_HELD;
    releaseBacking(backing);
  }
}

export interface BindGroupState {
  id: number | null | undefined;
  offsetLen: number;
  offsets: number[];
}

export function resetBindGroups(slots: BindGroupState[]): void {
  for (let i = 0; i < slots.length; i++) {
    const slot = slots[i];
    if (slot !== undefined) {
      slot.id = undefined;
      slot.offsetLen = 0;
    }
  }
}

function slotFor(slots: BindGroupState[], index: number): BindGroupState {
  let slot = slots[index];
  if (slot === undefined) {
    slot = { id: undefined, offsetLen: 0, offsets: [] };
    slots[index] = slot;
  }
  return slot;
}

function sliceEqual(cached: number[], cachedLen: number, data: Uint32Array, start: number, len: number): boolean {
  if (cachedLen !== len) return false;
  for (let j = 0; j < len; j++) {
    if (cached[j] !== data[start + j]) return false;
  }
  return true;
}

export function batchBindGroupNone(
  batch: CommandBatch,
  slots: BindGroupState[],
  index: number,
  bindGroup: unknown,
  group: number | null,
): void {
  const slot = index < 32 ? slotFor(slots, index) : undefined;
  if (slot !== undefined && slot.id === group && slot.offsetLen === 0) return;
  if (slot !== undefined) {
    slot.id = group;
    slot.offsetLen = 0;
  }
  if (group !== null) batch.hold(bindGroup);
  batch.push3(OP.setBindGroup, index, opt(group));
  batch.offsetsNone();
}

export function batchBindGroupSlice(
  batch: CommandBatch,
  slots: BindGroupState[],
  index: number,
  bindGroup: unknown,
  group: number | null,
  data: Uint32Array,
  start: number,
  len: number,
): void {
  const slot = index < 32 ? slotFor(slots, index) : undefined;
  if (slot !== undefined && slot.id === group && sliceEqual(slot.offsets, slot.offsetLen, data, start, len)) {
    return;
  }
  if (slot !== undefined) {
    slot.id = group;
    slot.offsetLen = len;
    const cached = slot.offsets;
    for (let j = 0; j < len; j++) cached[j] = data[start + j];
    cached.length = len;
  }
  if (group !== null) batch.hold(bindGroup);
  batch.push3(OP.setBindGroup, index, opt(group));
  batch.offsetsSlice(data, start, len);
}

export function batchBindGroupIterable(
  batch: CommandBatch,
  slots: BindGroupState[],
  index: number,
  bindGroup: unknown,
  group: number | null,
  iter: Iterable<number>,
): void {
  const startLen = batch.len;
  batch.push3(OP.setBindGroup, index, opt(group));
  let count: number;
  try {
    count = batch.offsetsIterable(iter);
  } catch (e) {
    batch.len = startLen;
    throw e;
  }
  const dataStart = startLen + 4;
  const slot = index < 32 ? slotFor(slots, index) : undefined;
  if (
    slot !== undefined &&
    slot.id === group &&
    slot.offsetLen === count &&
    batch.offsetsEqual(dataStart, count, slot.offsets)
  ) {
    batch.len = startLen;
    return;
  }
  if (slot !== undefined) {
    slot.id = group;
    slot.offsetLen = count;
    batch.copyOffsets(dataStart, count, slot.offsets);
  }
  if (group !== null) batch.hold(bindGroup);
}

const INDEX_FORMATS: Record<string, number> = { uint16: 0, uint32: 1 };

export function indexFormatCode(format: unknown): number {
  if (format === "uint16") return 0;
  if (format === "uint32") return 1;
  const name = String(format);
  const code = Object.prototype.hasOwnProperty.call(INDEX_FORMATS, name) ? INDEX_FORMATS[name] : undefined;
  if (code === undefined) {
    throw new TypeError(`GPUIndexFormat: unknown variant \`${name}\`, expected one of ["uint16", "uint32"]`);
  }
  return code;
}
