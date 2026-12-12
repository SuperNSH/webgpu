interface GPUOffscreenCanvasImageData {
  data: number[];
  width: number;
  height: number;
  format: GPUTextureFormat;
}

const ROW_ALIGNMENT = 256;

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
    const texture = this.context.getTexture();
    const commandEncoder = device.createCommandEncoder();
    const bytesPerRow = this.width * 4;
    const paddedBytesPerRow = Math.ceil(bytesPerRow / ROW_ALIGNMENT) * ROW_ALIGNMENT;
    const buffer = device.createBuffer({
      size: paddedBytesPerRow * this.height,
      usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
    });
    commandEncoder.copyTextureToBuffer(
      { texture: texture },
      { buffer: buffer, bytesPerRow: paddedBytesPerRow },
      [this.width, this.height],
    );
    device.queue.submit([commandEncoder.finish()]);

    return buffer.mapAsync(GPUMapMode.READ).then(() => {
      const mapped = new Uint8Array(buffer.getMappedRange());
      let packed: Uint8Array;
      if (paddedBytesPerRow === bytesPerRow) {
        packed = mapped.slice(0, bytesPerRow * this.height);
      } else {
        packed = new Uint8Array(bytesPerRow * this.height);
        for (let y = 0; y < this.height; y++) {
          const row = y * paddedBytesPerRow;
          packed.set(mapped.subarray(row, row + bytesPerRow), y * bytesPerRow);
        }
      }
      const data: number[] = Array.from(packed);
      buffer.unmap();
      buffer.destroy();
      return {
        data,
        width: this.width,
        height: this.height,
        format: navigator.gpu.getPreferredCanvasFormat(),
      };
    });
  }
}

class GPUOffscreenCanvasContext implements GPUCanvasContext {
  readonly __brand = "GPUCanvasContext" as const;

  private textureFormat: GPUTextureFormat;
  private texture: GPUTexture | null = null;
  private device: GPUDevice | null = null;

  constructor(readonly canvas: GPUOffscreenCanvas) {
    this.textureFormat = navigator.gpu.getPreferredCanvasFormat();
  }

  getConfiguration(): GPUCanvasConfigurationOut | null {
    throw new Error("Method not implemented.");
  }

  present(): void {}

  getDevice(): GPUDevice {
    if (!this.device) {
      throw new Error("Device is not configured.");
    }
    return this.device;
  }

  getTexture(): GPUTexture {
    if (!this.texture) {
      throw new Error("Texture is not configured");
    }
    return this.texture;
  }

  configure(config: GPUCanvasConfiguration): undefined {
    this.device = config.device;
    this.texture = config.device.createTexture({
      size: [this.canvas.width, this.canvas.height],
      format: this.textureFormat,
      usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC | GPUTextureUsage.TEXTURE_BINDING,
    });
    return undefined;
  }

  unconfigure(): undefined {
    if (this.texture) {
      this.texture.destroy();
    }
    return undefined;
  }

  getCurrentTexture(): GPUTexture {
    if (!this.texture) {
      throw new Error("Texture is not configured");
    }
    return this.texture;
  }
}

