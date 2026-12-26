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

export const FLAG = {
  hasGroup: 1 << 8,
  hasBuffer: 1 << 8,
  isUint32: 1 << 8,
  hasSize: 1 << 9,
  hasInstanceCount: 1 << 8,
  hasFirstVertex: 1 << 9,
  hasFirstInstance: 1 << 10,
  hasFirstIndex: 1 << 9,
  hasBaseVertex: 1 << 10,
  hasIndexedFirstInstance: 1 << 11,
  hasY: 1 << 8,
  hasZ: 1 << 9,
} as const;

export const BATCH: unique symbol = Symbol("nsh-webgpu.batch");

const U32_MOD = 4_294_967_296;

export function u64Lo(value: number): number {
  return value >>> 0;
}

export function u64Hi(value: number): number {
  return Math.floor(value / U32_MOD) >>> 0;
}

interface BatchBacking {
  buffer: Uint32Array;
  f32: Float32Array;
  held: unknown[];
}

const POOL_MAX_SIZE = 4;
const POOL_MAX_WORDS = 32_768;
const INITIAL_WORDS = 64;
const EMPTY_BUFFER = new Uint32Array(0);
const EMPTY_F32 = new Float32Array(0);
const EMPTY_HELD: unknown[] = [];
const F64_SCRATCH = new Float64Array(1);
const F64_WORDS = new Uint32Array(F64_SCRATCH.buffer);
const backingPool: BatchBacking[] = [];

function acquireBacking(): BatchBacking {
  const existing = backingPool.pop();
  if (existing !== undefined) return existing;
  const buffer = new Uint32Array(INITIAL_WORDS);
  return { buffer, f32: new Float32Array(buffer.buffer), held: [] };
}

function releaseBacking(backing: BatchBacking): void {
  backing.held.length = 0;
  if (backing.buffer.length <= POOL_MAX_WORDS && backingPool.length < POOL_MAX_SIZE) {
    backingPool.push(backing);
  }
}

export class CommandBatch {
  ended = false;
  private backing: BatchBacking | null;
  private buffer: Uint32Array;
  private f32: Float32Array;
  len = 0;
  private held: unknown[];

  constructor() {
    const backing = acquireBacking();
    this.backing = backing;
    this.buffer = backing.buffer;
    this.f32 = backing.f32;
    this.held = backing.held;
  }

  private ensure(extra: number): void {
    const needed = this.len + extra;
    if (needed <= this.buffer.length) return;
    let size = this.buffer.length > 0 ? this.buffer.length * 2 : INITIAL_WORDS;
    while (size < needed) size *= 2;
    const next = new Uint32Array(size);
    next.set(this.buffer);
    const nextF32 = new Float32Array(next.buffer);
    this.buffer = next;
    this.f32 = nextF32;
    if (this.backing !== null) {
      this.backing.buffer = next;
      this.backing.f32 = nextF32;
    }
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

  pushDraw(vc: number, ic: number | undefined, fv: number | undefined, fi: number | undefined): void {
    let header = OP.draw;
    let count = 2;
    if (ic !== undefined) {
      header |= FLAG.hasInstanceCount;
      count++;
    }
    if (fv !== undefined) {
      header |= FLAG.hasFirstVertex;
      count++;
    }
    if (fi !== undefined) {
      header |= FLAG.hasFirstInstance;
      count++;
    }
    this.ensure(count);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = header;
    buf[i++] = vc;
    if (ic !== undefined) buf[i++] = ic;
    if (fv !== undefined) buf[i++] = fv;
    if (fi !== undefined) buf[i++] = fi;
    this.len = i;
  }

  pushDrawIndexed(
    ic: number,
    inst: number | undefined,
    fi: number | undefined,
    bv: number | undefined,
    fins: number | undefined,
  ): void {
    let header = OP.drawIndexed;
    let count = 2;
    if (inst !== undefined) {
      header |= FLAG.hasInstanceCount;
      count++;
    }
    if (fi !== undefined) {
      header |= FLAG.hasFirstIndex;
      count++;
    }
    if (bv !== undefined) {
      header |= FLAG.hasBaseVertex;
      count++;
    }
    if (fins !== undefined) {
      header |= FLAG.hasIndexedFirstInstance;
      count++;
    }
    this.ensure(count);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = header;
    buf[i++] = ic;
    if (inst !== undefined) buf[i++] = inst;
    if (fi !== undefined) buf[i++] = fi;
    if (bv !== undefined) buf[i++] = bv >>> 0;
    if (fins !== undefined) buf[i++] = fins;
    this.len = i;
  }

  pushDispatch(x: number, y: number | undefined, z: number | undefined): void {
    let header = OP.dispatchWorkgroups;
    let count = 2;
    if (y !== undefined) {
      header |= FLAG.hasY;
      count++;
    }
    if (z !== undefined) {
      header |= FLAG.hasZ;
      count++;
    }
    this.ensure(count);
    const buf = this.buffer;
    let i = this.len;
    buf[i++] = header;
    buf[i++] = x;
    if (y !== undefined) buf[i++] = y;
    if (z !== undefined) buf[i++] = z;
    this.len = i;
  }

  pushIndirect(op: number, buffer: number, offset: number): void {
    this.push4(op, buffer, u64Lo(offset), u64Hi(offset));
  }

  pushViewport(op: number, x: number, y: number, w: number, h: number, minDepth: number, maxDepth: number): void {
    this.ensure(7);
    let i = this.len;
    this.buffer[i++] = op;
    const f32 = this.f32;
    f32[i++] = x;
    f32[i++] = y;
    f32[i++] = w;
    f32[i++] = h;
    f32[i++] = minDepth;
    f32[i++] = maxDepth;
    this.len = i;
  }

  pushBlendConstant(op: number, r: number, g: number, b: number, a: number): void {
    this.ensure(9);
    const buf = this.buffer;
    const f64 = F64_SCRATCH;
    const f64w = F64_WORDS;
    let i = this.len;
    buf[i++] = op;
    f64[0] = r;
    buf[i++] = f64w[0];
    buf[i++] = f64w[1];
    f64[0] = g;
    buf[i++] = f64w[0];
    buf[i++] = f64w[1];
    f64[0] = b;
    buf[i++] = f64w[0];
    buf[i++] = f64w[1];
    f64[0] = a;
    buf[i++] = f64w[0];
    buf[i++] = f64w[1];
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

  take(): Uint32Array {
    // why: nsh-js copies this Uint32Array subarray synchronously in JsIn::as_buffer() before returning, so reusing the backing buffer is safe.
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
    this.f32 = EMPTY_F32;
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
  if (group !== null) {
    batch.hold(bindGroup);
    batch.push3(OP.setBindGroup | FLAG.hasGroup, index, group);
  } else {
    batch.push2(OP.setBindGroup, index);
  }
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
  if (group !== null) {
    batch.hold(bindGroup);
    batch.push3(OP.setBindGroup | FLAG.hasGroup, index, group);
  } else {
    batch.push2(OP.setBindGroup, index);
  }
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
  if (group !== null) {
    batch.push3(OP.setBindGroup | FLAG.hasGroup, index, group);
  } else {
    batch.push2(OP.setBindGroup, index);
  }
  let count: number;
  try {
    count = batch.offsetsIterable(iter);
  } catch (e) {
    batch.len = startLen;
    throw e;
  }
  const dataStart = startLen + (group !== null ? 4 : 3);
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
