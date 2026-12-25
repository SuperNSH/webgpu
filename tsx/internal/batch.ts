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
} as const;

export const BATCH: unique symbol = Symbol("nsh-webgpu.batch");

export function opt(value: number | null | undefined): number {
  return value === undefined || value === null ? Number.NaN : value;
}

export class CommandBatch {
  ended = false;
  private buffer = new Float64Array(64);
  len = 0;
  private readonly held: unknown[] = [];

  private ensure(extra: number): void {
    const needed = this.len + extra;
    if (needed <= this.buffer.length) return;
    let size = this.buffer.length * 2;
    while (size < needed) size *= 2;
    const next = new Float64Array(size);
    next.set(this.buffer);
    this.buffer = next;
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

  take(): Float64Array {
    // why: nsh-js copies this Float64Array subarray synchronously in JsIn::as_buffer() before returning, so reusing the backing buffer is safe.
    const out = this.buffer.subarray(0, this.len);
    this.len = 0;
    this.held.length = 0;
    return out;
  }
}

const INDEX_FORMATS: Record<string, number> = { uint16: 0, uint32: 1 };

export function indexFormatCode(format: unknown): number {
  const name = String(format);
  const code = Object.prototype.hasOwnProperty.call(INDEX_FORMATS, name) ? INDEX_FORMATS[name] : undefined;
  if (code === undefined) {
    throw new TypeError(`GPUIndexFormat: unknown variant \`${name}\`, expected one of ["uint16", "uint32"]`);
  }
  return code;
}
