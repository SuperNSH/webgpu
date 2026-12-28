import { callAsync, call, WgpuImageBitmap } from "./internal/native";
import { INTERNAL, internal, track } from "./internal/object";

interface Made {
  id: number;
  width: number;
  height: number;
  premultiplied: boolean;
}

export class ImageBitmap {
  #id: number | null;
  #width: number;
  #height: number;
  readonly #premultiplied: boolean;

  constructor(token: unknown, made: Made) {
    internal(token);
    this.#id = made.id;
    this.#width = made.width;
    this.#height = made.height;
    this.#premultiplied = made.premultiplied;
    track(this, made.id);
  }

  get width(): number {
    return this.#width;
  }

  get height(): number {
    return this.#height;
  }

  close(): void {
    if (this.#id === null) return;
    WgpuImageBitmap.close(this.#id);
    this.#id = null;
    this.#width = 0;
    this.#height = 0;
  }

  static handleOf(bitmap: ImageBitmap): number | null {
    return bitmap.#id;
  }

  static premultipliedOf(bitmap: ImageBitmap): boolean {
    return bitmap.#premultiplied;
  }

  static straightPixelsOf(bitmap: ImageBitmap, what: string): Uint8Array {
    const id = bitmap.#id;
    if (id === null) throw new DOMException(`${what}: the ImageBitmap is closed`, "InvalidStateError");
    const pixels = new Uint8Array(call(() => WgpuImageBitmap.pixels(id)));
    return bitmap.#premultiplied ? unpremultiply(pixels) : pixels;
  }

  get [Symbol.toStringTag](): string {
    return "ImageBitmap";
  }
}

interface ImageDataLike {
  data: Uint8ClampedArray | Uint8Array;
  width: number;
  height: number;
}

function isImageData(value: unknown): value is ImageDataLike {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Partial<ImageDataLike>;
  return ArrayBuffer.isView(v.data) && typeof v.width === "number" && typeof v.height === "number";
}

function bufferSource(value: unknown): Uint8Array | null {
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer as ArrayBuffer, value.byteOffset, value.byteLength);
  return null;
}

function unpremultiply(data: Uint8Array): Uint8Array {
  const out = new Uint8Array(data);
  for (let i = 0; i + 3 < out.length; i += 4) {
    const a = out[i + 3];
    for (let c = 0; c < 3; c++) {
      out[i + c] = a === 0 ? 0 : Math.min(255, Math.floor((out[i + c] * 255 + (a >> 1)) / a));
    }
  }
  return out;
}

async function make(image: unknown, options: ImageBitmapOptions | undefined, crop: number[] | undefined): Promise<ImageBitmap> {
  const nativeOptions = { ...(options ?? {}), ...(crop ? { crop } : {}) };
  if (image instanceof ImageBitmap) {
    const pixels = ImageBitmap.straightPixelsOf(image, "createImageBitmap");
    const made = call(() => WgpuImageBitmap.fromPixels(pixels, image.width, image.height, nativeOptions)) as Made;
    return new ImageBitmap(INTERNAL, made);
  }
  if (isImageData(image)) {
    const bytes = new Uint8Array(image.data.buffer as ArrayBuffer, image.data.byteOffset, image.data.byteLength);
    const made = call(() => WgpuImageBitmap.fromPixels(bytes, image.width, image.height, nativeOptions)) as Made;
    return new ImageBitmap(INTERNAL, made);
  }
  let bytes: Uint8Array | null = bufferSource(image);
  if (bytes === null && typeof (image as { arrayBuffer?: unknown })?.arrayBuffer === "function") {
    bytes = new Uint8Array(await (image as { arrayBuffer(): Promise<ArrayBuffer> }).arrayBuffer());
  }
  if (bytes === null) {
    throw new TypeError(
      "createImageBitmap: the source must be an ArrayBuffer, an ArrayBufferView, an ImageData, an ImageBitmap or a Blob",
    );
  }
  const made = (await callAsync(() => WgpuImageBitmap.decode(bytes, nativeOptions))) as Made;
  return new ImageBitmap(INTERNAL, made);
}

export function createImageBitmap(
  image: ArrayBuffer | ArrayBufferView | ImageBitmapSource,
  options?: ImageBitmapOptions,
): Promise<ImageBitmap>;
export function createImageBitmap(
  image: ArrayBuffer | ArrayBufferView | ImageBitmapSource,
  sx: number,
  sy: number,
  sw: number,
  sh: number,
  options?: ImageBitmapOptions,
): Promise<ImageBitmap>;
export function createImageBitmap(
  image: ArrayBuffer | ArrayBufferView | ImageBitmapSource,
  a?: ImageBitmapOptions | number,
  sy?: number,
  sw?: number,
  sh?: number,
  options?: ImageBitmapOptions,
): Promise<ImageBitmap> {
  return (async () => {
    if (typeof a === "number") {
      const rect = [a, sy, sw, sh].map((v, i) => {
        const n = Math.trunc(Number(v));
        if (!Number.isFinite(n)) throw new TypeError(`createImageBitmap: crop argument ${i} is not a number`);
        return n;
      });
      if (rect[2] === 0 || rect[3] === 0) {
        throw new RangeError("createImageBitmap: the crop width and height must not be 0");
      }
      return make(image, options, rect);
    }
    return make(image, a, undefined);
  })();
}

export type ImageBitmapSource = ImageBitmap | ImageDataLike | { arrayBuffer(): Promise<ArrayBuffer> };
