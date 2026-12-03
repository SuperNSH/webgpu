import { call, callAsync, WgpuAdapter } from "../internal/native";
import { HANDLE, INTERNAL, internal, track } from "../internal/object";
import { wire } from "../internal/wire";
import { type AdapterInfoData, GPUAdapterInfo } from "./GPUAdapterInfo";
import { GPUDevice } from "./GPUDevice";
import { GPUSupportedFeatures } from "./GPUSupportedFeatures";
import { GPUSupportedLimits } from "./GPUSupportedLimits";
import type { SpecGPUAdapter } from "../types/spec";

export class GPUAdapter implements SpecGPUAdapter {
  declare readonly __brand: "GPUAdapter";
  readonly [HANDLE]: number;
  readonly #features: GPUSupportedFeatures;
  readonly #limits: GPUSupportedLimits;
  readonly #info: GPUAdapterInfo;

  constructor(token: unknown, id: number) {
    internal(token);
    this[HANDLE] = id;
    track(this, id);
    this.#features = new GPUSupportedFeatures(INTERNAL, call(() => WgpuAdapter.features(id)));
    this.#limits = new GPUSupportedLimits(
      INTERNAL,
      call(() => WgpuAdapter.limits(id)) as Record<string, number>,
    );
    this.#info = new GPUAdapterInfo(INTERNAL, call(() => WgpuAdapter.info(id)) as AdapterInfoData);
  }

  get features(): GPUSupportedFeatures {
    return this.#features;
  }

  get limits(): GPUSupportedLimits {
    return this.#limits;
  }

  get info(): GPUAdapterInfo {
    return this.#info;
  }

  async requestDevice(descriptor?: GPUDeviceDescriptor): Promise<GPUDevice> {
    const desc =
      descriptor?.requiredFeatures === undefined
        ? (descriptor ?? {})
        : { ...descriptor, requiredFeatures: Array.from(descriptor.requiredFeatures, (f) => String(f)) };
    const id = await callAsync(() => WgpuAdapter.requestDevice(this[HANDLE], wire(desc)));
    return new GPUDevice(INTERNAL, id, this.#info, descriptor ?? {});
  }

  toJSON(): { features: GPUSupportedFeatures; limits: GPUSupportedLimits; info: GPUAdapterInfo } {
    return { features: this.#features, limits: this.#limits, info: this.#info };
  }

  get [Symbol.toStringTag](): string {
    return "GPUAdapter";
  }
}
