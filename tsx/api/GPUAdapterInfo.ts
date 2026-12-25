import { internal } from "../internal/object";

export interface GPUMemoryHeapInfo {
  readonly size: number;
  readonly properties: number;
}

export interface AdapterInfoData {
  vendor: string;
  architecture: string;
  device: string;
  description: string;
  subgroupMinSize: number;
  subgroupMaxSize: number;
  isFallbackAdapter: boolean;
  backend: string;
  type: string;
  vkDriverVersion: number | null;
  memoryHeaps: GPUMemoryHeapInfo[];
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

  get backend(): string {
    return this.#info.backend;
  }

  get type(): string {
    return this.#info.type;
  }

  get vkDriverVersion(): number | null {
    return this.#info.vkDriverVersion;
  }

  get memoryHeaps(): GPUMemoryHeapInfo[] {
    return this.#info.memoryHeaps.map((h) => ({ ...h }));
  }

  toJSON(): AdapterInfoData {
    return {
      ...this.#info,
      memoryHeaps: this.memoryHeaps,
    };
  }

  get [Symbol.toStringTag](): string {
    return "GPUAdapterInfo";
  }
}
