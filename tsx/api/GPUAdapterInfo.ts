import { internal } from "../internal/object";

export interface AdapterInfoData {
  vendor: string;
  architecture: string;
  device: string;
  description: string;
  subgroupMinSize: number;
  subgroupMaxSize: number;
  isFallbackAdapter: boolean;
}

export class GPUAdapterInfo {
  get __brand(): "GPUAdapterInfo" {
    return "GPUAdapterInfo";
  }
  readonly #info: AdapterInfoData;

  constructor(token: unknown, info: AdapterInfoData) {
    internal(token);
    this.#info = info;
  }

  get vendor(): string {
    return this.#info.vendor;
  }

  get architecture(): string {
    return this.#info.architecture;
  }

  get device(): string {
    return this.#info.device;
  }

  get description(): string {
    return this.#info.description;
  }

  get subgroupMinSize(): number {
    return this.#info.subgroupMinSize;
  }

  get subgroupMaxSize(): number {
    return this.#info.subgroupMaxSize;
  }

  get isFallbackAdapter(): boolean {
    return this.#info.isFallbackAdapter;
  }

  toJSON(): AdapterInfoData {
    return { ...this.#info };
  }

  get [Symbol.toStringTag](): string {
    return "GPUAdapterInfo";
  }
}
