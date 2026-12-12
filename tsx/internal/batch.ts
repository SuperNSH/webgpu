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
  readonly words: number[] = [];
  private readonly held: unknown[] = [];

  hold(object: unknown): void {
    this.held.push(object);
  }

  offsets(offsets: ArrayLike<number>): void {
    this.words.push(offsets.length);
    for (let i = 0; i < offsets.length; i++) this.words.push(offsets[i]);
  }

  take(): Float64Array {
    const words = new Float64Array(this.words);
    this.words.length = 0;
    this.held.length = 0;
    return words;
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
