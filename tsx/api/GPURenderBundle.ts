import { ObjectBase } from "../internal/object";
import type { SpecGPURenderBundle } from "../types/spec";

export class GPURenderBundle extends ObjectBase implements SpecGPURenderBundle {
  declare readonly __brand: "GPURenderBundle";

  get [Symbol.toStringTag](): string {
    return "GPURenderBundle";
  }
}
