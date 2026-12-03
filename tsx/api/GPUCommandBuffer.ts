import { ObjectBase } from "../internal/object";
import type { SpecGPUCommandBuffer } from "../types/spec";

export class GPUCommandBuffer extends ObjectBase implements SpecGPUCommandBuffer {
  declare readonly __brand: "GPUCommandBuffer";

  get [Symbol.toStringTag](): string {
    return "GPUCommandBuffer";
  }
}
