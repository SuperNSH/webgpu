import { call, callAsync, Wgpu } from "../internal/native";
import { INTERNAL, internal } from "../internal/object";
import { wire } from "../internal/wire";
import { GPUAdapter } from "./GPUAdapter";
import { WGSLLanguageFeatures } from "./GPUSupportedFeatures";
import type { SpecGPU } from "../types/spec";

export class GPU implements SpecGPU {
  declare readonly __brand: "GPU";
  #wgsl: WGSLLanguageFeatures | undefined;

  constructor(token: unknown) {
    internal(token);
  }

  async requestAdapter(options?: GPURequestAdapterOptions): Promise<GPUAdapter | null> {
    const id = await callAsync(() => Wgpu.requestAdapter(wire(options ?? {})));
    return id == null ? null : new GPUAdapter(INTERNAL, id);
  }

  getPreferredCanvasFormat(): GPUTextureFormat {
    return Wgpu.preferredCanvasFormat() as GPUTextureFormat;
  }

  get wgslLanguageFeatures(): WGSLLanguageFeatures {
    this.#wgsl ??= new WGSLLanguageFeatures(
      INTERNAL,
      call(() => Wgpu.wgslLanguageFeatures()),
    );
    return this.#wgsl;
  }

  get [Symbol.toStringTag](): string {
    return "GPU";
  }
}

export const gpu = new GPU(INTERNAL);
