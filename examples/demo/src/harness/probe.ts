import { context, signal } from "nsh";
import type { RNCanvasContext } from "nsh-webgpu";
import { base64, decodePng, encodePng, type Image, shrink } from "./png";

export interface Snapshot {
  file: string;
  url: string;
  time?: number;
  clear: [number, number, number, number];
  frames?: number;
  step?: number;
}

export interface ProbeOptions {
  frame?: number;
  snapshot?: Snapshot;
}

export const snapshotMode = signal(false);

export const SNAPSHOT_SIZE = 1024;

const CHANNEL_TOLERANCE = 26;

export class Probe {
  readonly status = signal("");
  readonly errors = signal<string[]>([]);
  #frames = 0;
  #captured = false;
  #devices = new WeakSet<GPUDevice>();

  constructor(
    readonly name: string,
    readonly options: ProbeOptions = {},
  ) {
    this.status.set(`probe ${name}: waiting`);
  }

  get snapshot(): Snapshot | undefined {
    return snapshotMode() ? this.options.snapshot : undefined;
  }

  watch(device: GPUDevice): GPUDevice {
    if (this.#devices.has(device)) return device;
    this.#devices.add(device);
    device.addEventListener("uncapturederror", (event) => {
      const message = (event as GPUUncapturedErrorEvent).error.message;
      console.warn(`[gallery] ${this.name}: uncaptured GPU error: ${message}`);
      this.errors.update((list) => [...list, message]);
    });
    return device;
  }

  context<C extends RNCanvasContext>(ctx: C): C {
    const configure = ctx.configure.bind(ctx);
    const probe = this;
    ctx.configure = (config: GPUCanvasConfiguration) => {
      if (probe.snapshot) {
        ctx.canvas.width = SNAPSHOT_SIZE;
        ctx.canvas.height = SNAPSHOT_SIZE;
      }
      probe.watch(config.device);
      configure({ ...config, usage: (config.usage ?? GPUTextureUsage.RENDER_ATTACHMENT) | GPUTextureUsage.COPY_SRC });
    };
    return ctx;
  }

  run(render: () => void): void {
    const snapshot = this.snapshot;
    const time = snapshot?.time === undefined ? undefined : snapshot.time + this.#frames * (snapshot.step ?? 0);
    if (time === undefined) {
      render();
      return;
    }
    const now = Date.now;
    Date.now = () => time;
    try {
      render();
    } finally {
      Date.now = now;
    }
  }

  get snapshotDone(): boolean {
    return this.#captured && this.snapshot !== undefined;
  }

  frame(device: GPUDevice, ctx: RNCanvasContext): boolean {
    const index = this.#frames++;
    const target = this.snapshot ? (this.snapshot.frames ?? 0) : (this.options.frame ?? 0);
    if (this.#captured || index !== target) return false;
    this.#captured = true;
    const texture = ctx.getCurrentTexture();
    const encoder = device.createCommandEncoder({ label: "gallery probe" });
    const read = copyOut(device, encoder, texture);
    device.queue.submit([encoder.finish()]);
    const snapshot = this.snapshot;
    read()
      .then(async (image) => {
        await device.queue.onSubmittedWorkDone();
        await this.report(image, index, snapshot);
      })
      .catch((error: unknown) => this.status.set(`probe ${this.name}: failed: ${String(error)}`));
    return true;
  }

  fail(error: unknown): void {
    console.warn(`[gallery] ${this.name}: ${String(error)}`);
    this.status.set(`probe ${this.name}: failed: ${String(error)}`);
  }

  async report(image: Image, frame: number, snapshot?: Snapshot): Promise<void> {
    await turn();
    let line = `probe ${this.name}: ${image.width}x${image.height} frame=${frame} err=${this.errors().length} ${summarize(image)}`;
    logPng(snapshot ? `${this.name}-snapshot` : this.name, image);
    if (snapshot) {
      await turn();
      const reference = decodePng(new Uint8Array(await (await fetch(snapshot.url)).arrayBuffer()));
      const { differ, total } = await compare(image, snapshot.clear, reference);
      line += ` snapshot=${snapshot.file}:${differ}/${total}`;
    }
    this.status.set(line);
  }
}

export const ProbeContext = context<Probe>(new Probe("unnamed"));

export function copyOut(device: GPUDevice, encoder: GPUCommandEncoder, texture: GPUTexture): () => Promise<Image> {
  const { width, height } = texture;
  const bytesPerPixel = texture.format === "rgba16float" ? 8 : 4;
  const bytesPerRow = Math.ceil((width * bytesPerPixel) / 256) * 256;
  const buffer = device.createBuffer({
    label: "gallery probe readback",
    size: bytesPerRow * height,
    usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
  });
  encoder.copyTextureToBuffer({ texture }, { buffer, bytesPerRow }, [width, height]);
  const format = texture.format;
  return async () => {
    await buffer.mapAsync(GPUMapMode.READ);
    const padded = new Uint8Array(buffer.getMappedRange().slice(0));
    buffer.unmap();
    buffer.destroy();
    const rgba = new Uint8Array(width * height * 4);
    if (format === "rgba16float") {
      const view = new DataView(padded.buffer);
      for (let y = 0; y < height; y++) {
        for (let x = 0; x < width; x++) {
          for (let c = 0; c < 4; c++) {
            const v = half(view.getUint16(y * bytesPerRow + x * 8 + c * 2, true));
            rgba[(y * width + x) * 4 + c] = Math.round(Math.min(1, Math.max(0, v)) * 255);
          }
        }
      }
      return { width, height, rgba };
    }
    if (format === "rgb10a2unorm") {
      const view = new DataView(padded.buffer);
      for (let y = 0; y < height; y++) {
        for (let x = 0; x < width; x++) {
          const v = view.getUint32(y * bytesPerRow + x * 4, true);
          const d = (y * width + x) * 4;
          for (let c = 0; c < 3; c++) rgba[d + c] = Math.round((((v >>> (c * 10)) & 0x3ff) * 255) / 1023);
          rgba[d + 3] = (v >>> 30) * 85;
        }
      }
      return { width, height, rgba };
    }
    const bgra = format.startsWith("bgra");
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const s = y * bytesPerRow + x * 4;
        const d = (y * width + x) * 4;
        rgba[d] = padded[s + (bgra ? 2 : 0)];
        rgba[d + 1] = padded[s + 1];
        rgba[d + 2] = padded[s + (bgra ? 0 : 2)];
        rgba[d + 3] = padded[s + 3];
      }
    }
    return { width, height, rgba };
  };
}

function half(bits: number): number {
  const sign = bits & 0x8000 ? -1 : 1;
  const exponent = (bits >> 10) & 0x1f;
  const fraction = bits & 0x3ff;
  if (exponent === 0) return sign * 2 ** -14 * (fraction / 1024);
  if (exponent === 0x1f) return fraction ? Number.NaN : sign * Number.POSITIVE_INFINITY;
  return sign * 2 ** (exponent - 15) * (1 + fraction / 1024);
}

export function summarize(image: Image): string {
  const counts = new Map<number, number>();
  const { rgba } = image;
  const total = image.width * image.height;
  for (let i = 0; i < total; i++) {
    const s = i * 4;
    const key = ((rgba[s] >> 4) << 12) | ((rgba[s + 1] >> 4) << 8) | ((rgba[s + 2] >> 4) << 4) | (rgba[s + 3] >> 4);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const top = [...counts.entries()]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 5)
    .map(([key, n]) => `#${key.toString(16).padStart(4, "0")}:${((100 * n) / total).toFixed(1)}`);
  return `distinct=${counts.size} top=${top.join(",")}`;
}

const turn = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

const PIXELS_PER_TURN = 1 << 17;

async function compare(
  image: Image,
  clear: [number, number, number, number],
  reference: Image,
): Promise<{ differ: number; total: number }> {
  const total = reference.width * reference.height;
  if (image.width !== reference.width || image.height !== reference.height) return { differ: total, total };
  const a = image.rgba;
  const b = reference.rgba;
  let differ = 0;
  for (let start = 0; start < a.length; start += PIXELS_PER_TURN * 4) {
    await turn();
    const end = Math.min(a.length, start + PIXELS_PER_TURN * 4);
    for (let i = start; i < end; i += 4) {
      const rest = (1 - a[i + 3] / 255) * 255;
      for (let c = 0; c < 4; c++) {
        if (Math.abs(Math.round(a[i + c] + rest * clear[c]) - b[i + c]) > CHANNEL_TOLERANCE) {
          differ++;
          break;
        }
      }
    }
  }
  return { differ, total };
}

export function logPng(name: string, image: Image): void {
  console.log(`PNG ${name} ${base64(encodePng(shrink(image, 640)))}`);
}
