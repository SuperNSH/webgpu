interface GPUOffscreenCanvasImageData {
  data: number[];
  width: number;
  height: number;
  format: GPUTextureFormat;
}

const ROW_ALIGNMENT = 256;

function bytesPerPixel(format: GPUTextureFormat): number {
  if (/^(rgba32)/.test(format)) return 16;
  if (/^(rg32|rgba16)/.test(format)) return 8;
  if (/^(rgba8|bgra8|rg16|r32|rgb10a2|rg11b10|rgb9e5)/.test(format)) return 4;
  if (/^(rg8|r16)/.test(format)) return 2;
  if (/^r8/.test(format)) return 1;
  throw new TypeError(`getImageData() cannot read a ${format} canvas`);
}

export class GPUOffscreenCanvas {
  width: number;
  height: number;

  private context: GPUOffscreenCanvasContext;

  constructor(width: number, height: number) {
    this.width = width;
    this.height = height;
    this.context = new GPUOffscreenCanvasContext(this);
  }

  getContext(contextId: "webgpu"): GPUOffscreenCanvasContext | null {
    if (contextId === "webgpu") {
      return this.context;
    }
    return null;
  }

  getImageData(): Promise<GPUOffscreenCanvasImageData> {
    const device = this.context.getDevice();
    const texture = this.context.getCurrentTexture();
    const { width, height, format } = texture;
    const bytesPerRow = width * bytesPerPixel(format);
    const paddedBytesPerRow = Math.ceil(bytesPerRow / ROW_ALIGNMENT) * ROW_ALIGNMENT;
    const buffer = device.createBuffer({
      size: paddedBytesPerRow * height,
      usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
    });
    const commandEncoder = device.createCommandEncoder();
    commandEncoder.copyTextureToBuffer(
      { texture },
      { buffer, bytesPerRow: paddedBytesPerRow },
      [width, height],
    );
    device.queue.submit([commandEncoder.finish()]);

    return buffer.mapAsync(GPUMapMode.READ).then(() => {
      const mapped = new Uint8Array(buffer.getMappedRange());
      let packed: Uint8Array;
      if (paddedBytesPerRow === bytesPerRow) {
        packed = mapped.slice(0, bytesPerRow * height);
      } else {
        packed = new Uint8Array(bytesPerRow * height);
        for (let y = 0; y < height; y++) {
          const row = y * paddedBytesPerRow;
          packed.set(mapped.subarray(row, row + bytesPerRow), y * bytesPerRow);
        }
      }
      const data: number[] = Array.from(packed);
      buffer.unmap();
      buffer.destroy();
      return { data, width, height, format };
    });
  }
}

class GPUOffscreenCanvasContext implements GPUCanvasContext {
  readonly __brand = "GPUCanvasContext" as const;

  private configuration: GPUCanvasConfigurationOut | null = null;
  private texture: GPUTexture | null = null;

  constructor(readonly canvas: GPUOffscreenCanvas) {}

  getConfiguration(): GPUCanvasConfigurationOut | null {
    const configuration = this.configuration;
    if (!configuration) return null;
    return {
      ...configuration,
      viewFormats: [...configuration.viewFormats],
      toneMapping: { ...configuration.toneMapping },
    };
  }

  present(): void {}

  getDevice(): GPUDevice {
    if (!this.configuration) {
      throw new Error("Device is not configured.");
    }
    return this.configuration.device;
  }

  configure(config: GPUCanvasConfiguration): undefined {
    const configuration: GPUCanvasConfigurationOut = {
      device: config.device,
      format: config.format,
      usage: config.usage ?? GPUTextureUsage.RENDER_ATTACHMENT,
      viewFormats: Array.from(config.viewFormats ?? []),
      colorSpace: config.colorSpace ?? "srgb",
      toneMapping: { mode: config.toneMapping?.mode ?? "standard" },
      alphaMode: config.alphaMode ?? "opaque",
    };
    const texture = this.createTexture(configuration);
    this.texture?.destroy();
    this.texture = texture;
    this.configuration = configuration;
    return undefined;
  }

  unconfigure(): undefined {
    this.texture?.destroy();
    this.texture = null;
    this.configuration = null;
    return undefined;
  }

  getCurrentTexture(): GPUTexture {
    const configuration = this.configuration;
    if (!configuration || !this.texture) {
      throw new Error("Texture is not configured");
    }
    if (this.texture.width !== this.canvas.width || this.texture.height !== this.canvas.height) {
      this.texture.destroy();
      this.texture = this.createTexture(configuration);
    }
    return this.texture;
  }

  private createTexture(configuration: GPUCanvasConfigurationOut): GPUTexture {
    return configuration.device.createTexture({
      size: [this.canvas.width, this.canvas.height],
      format: configuration.format,
      usage: configuration.usage | GPUTextureUsage.COPY_SRC,
      viewFormats: configuration.viewFormats,
    });
  }
}
