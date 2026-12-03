import { INTERNAL, internal } from "../internal/object";

export class GPUError {
  readonly #message: string;

  constructor(message: string) {
    if (new.target === GPUError) throw new TypeError("Illegal constructor");
    this.#message = String(message);
  }

  get message(): string {
    return this.#message;
  }
}

export class GPUValidationError extends GPUError {
  declare readonly __brand: "GPUValidationError";
}

export class GPUOutOfMemoryError extends GPUError {
  declare readonly __brand: "GPUOutOfMemoryError";
}

export class GPUInternalError extends GPUError {
  declare readonly __brand: "GPUInternalError";
}

export class GPUPipelineError extends DOMException {
  declare readonly __brand: "GPUPipelineError";
  readonly #reason: GPUPipelineErrorReason;

  constructor(message: string | undefined, options: GPUPipelineErrorInit) {
    super(message ?? "", "GPUPipelineError");
    this.#reason = options.reason;
  }

  get reason(): GPUPipelineErrorReason {
    return this.#reason;
  }
}

export class GPUUncapturedErrorEvent extends Event {
  declare readonly __brand: "GPUUncapturedErrorEvent";
  readonly #error: GPUError;

  constructor(type: string, init: { error: GPUError } & EventInit) {
    super(type, init);
    this.#error = init.error;
  }

  get error(): GPUError {
    return this.#error;
  }
}

export class GPUDeviceLostInfo {
  declare readonly __brand: "GPUDeviceLostInfo";
  readonly #reason: GPUDeviceLostReason;
  readonly #message: string;

  constructor(token: unknown, reason: GPUDeviceLostReason, message: string) {
    internal(token);
    this.#reason = reason;
    this.#message = message;
  }

  get reason(): GPUDeviceLostReason {
    return this.#reason;
  }

  get message(): string {
    return this.#message;
  }
}

export function gpuError(kind: string, message: string): GPUError {
  switch (kind) {
    case "out-of-memory":
      return new GPUOutOfMemoryError(message);
    case "internal":
      return new GPUInternalError(message);
    default:
      return new GPUValidationError(message);
  }
}

export function lostInfo(reason: string, message: string): GPUDeviceLostInfo {
  return new GPUDeviceLostInfo(INTERNAL, reason === "destroyed" ? "destroyed" : "unknown", message);
}
