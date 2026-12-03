import { call, WgpuShaderModule } from "../internal/native";
import { HANDLE, INTERNAL, internal, ObjectBase } from "../internal/object";
import { wire } from "../internal/wire";
import type { SpecGPUShaderModule } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";

interface MessageData {
  message: string;
  type: GPUCompilationMessageType;
  lineNum: number;
  linePos: number;
  offset: number;
  length: number;
}

export class GPUCompilationMessage {
  get __brand(): "GPUCompilationMessage" {
    return "GPUCompilationMessage";
  }
  readonly #data: MessageData;

  constructor(token: unknown, data: MessageData) {
    internal(token);
    this.#data = data;
  }

  get message(): string {
    return this.#data.message;
  }

  get type(): GPUCompilationMessageType {
    return this.#data.type;
  }

  get lineNum(): number {
    return this.#data.lineNum;
  }

  get linePos(): number {
    return this.#data.linePos;
  }

  get offset(): number {
    return this.#data.offset;
  }

  get length(): number {
    return this.#data.length;
  }
}

export class GPUCompilationInfo {
  get __brand(): "GPUCompilationInfo" {
    return "GPUCompilationInfo";
  }
  readonly #messages: readonly GPUCompilationMessage[];

  constructor(token: unknown, messages: readonly GPUCompilationMessage[]) {
    internal(token);
    this.#messages = Object.freeze([...messages]);
  }

  get messages(): readonly GPUCompilationMessage[] {
    return this.#messages;
  }
}

export class GPUShaderModule extends ObjectBase implements SpecGPUShaderModule {
  get __brand(): "GPUShaderModule" {
    return "GPUShaderModule";
  }

  async getCompilationInfo(): Promise<GPUCompilationInfo> {
    const messages = call(() => WgpuShaderModule.compilationInfo(this[HANDLE])) as MessageData[];
    return new GPUCompilationInfo(
      INTERNAL,
      messages.map((m) => new GPUCompilationMessage(INTERNAL, m)),
    );
  }

  get [Symbol.toStringTag](): string {
    return "GPUShaderModule";
  }
}

export function createShaderModule(device: GPUDevice, descriptor: GPUShaderModuleDescriptor): GPUShaderModule {
  const id = call(() => WgpuShaderModule.create(device[HANDLE], wire(descriptor)));
  return new GPUShaderModule(INTERNAL, id, descriptor.label);
}
