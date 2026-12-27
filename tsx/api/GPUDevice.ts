import { call, translate, unsupported, WgpuDevice } from "../internal/native";
import { HANDLE, INTERNAL, internal } from "../internal/object";
import type { SpecGPUDevice } from "../types/spec";
import type {
  GPUNativeExternalTextureDescriptor,
  GPUSharedFence,
  GPUSharedFenceDescriptor,
  GPUSharedTextureMemory,
  GPUSharedTextureMemoryDescriptor,
} from "../types";
import { createBindGroup, type GPUBindGroup } from "./GPUBindGroup";
import { createBindGroupLayout, type GPUBindGroupLayout } from "./GPUBindGroupLayout";
import { createBuffer, type GPUBuffer } from "./GPUBuffer";
import { createCommandEncoder, type GPUCommandEncoder } from "./GPUCommandEncoder";
import {
  createComputePipeline,
  createComputePipelineAsync,
  type GPUComputePipeline,
} from "./GPUComputePipeline";
import { type GPUExternalTexture, importExternalTexture } from "./GPUExternalTexture";
import { createPipelineLayout, type GPUPipelineLayout } from "./GPUPipelineLayout";
import { createQuerySet, type GPUQuerySet } from "./GPUQuerySet";
import { createRenderBundleEncoder, type GPURenderBundleEncoder } from "./GPURenderBundleEncoder";
import {
  createRenderPipeline,
  createRenderPipelineAsync,
  type GPURenderPipeline,
} from "./GPURenderPipeline";
import { createSampler, type GPUSampler } from "./GPUSampler";
import { importSharedTextureMemory } from "./GPUSharedTextureMemory";
import { createShaderModule, type GPUShaderModule } from "./GPUShaderModule";
import { createTexture, type GPUTexture } from "./GPUTexture";
import type { GPUAdapterInfo } from "./GPUAdapterInfo";
import { GPUQueue } from "./GPUQueue";
import { GPUSupportedFeatures } from "./GPUSupportedFeatures";
import { GPUSupportedLimits } from "./GPUSupportedLimits";
import {
  type GPUDeviceLostInfo,
  type GPUError,
  GPUUncapturedErrorEvent,
  gpuError,
  lostInfo,
} from "./errors";

type UncapturedErrorHandler = SpecGPUDevice["onuncapturederror"];

const wrappers = new Map<number, { deref(): GPUDevice | undefined }>();

const deviceFinalizer =
  typeof FinalizationRegistry === "function"
    ? new FinalizationRegistry<number>((id) => {
        if (!wrappers.get(id)?.deref()) wrappers.delete(id);
        try {
          WgpuDevice.release(id);
        } catch {
        }
      })
    : undefined;

const weakly = <T extends object>(target: T): { deref(): T | undefined } =>
  typeof WeakRef === "function" ? new WeakRef(target) : { deref: () => target };

export function deviceFor(id: number, create: () => GPUDevice): GPUDevice {
  return wrappers.get(id)?.deref() ?? create();
}

export class GPUDevice extends EventTarget implements SpecGPUDevice {
  declare readonly __brand: "GPUDevice";
  label: string;
  readonly [HANDLE]: number;
  readonly #features: GPUSupportedFeatures;
  readonly #limits: GPUSupportedLimits;
  readonly #adapterInfo: GPUAdapterInfo;
  readonly #queue: GPUQueue;
  readonly #lost: Promise<GPUDeviceLostInfo>;
  #resolveLost: ((info: GPUDeviceLostInfo) => void) | undefined;
  #handler: UncapturedErrorHandler = null;
  #handlerListener: ((event: Event) => void) | undefined;
  #listeners = new Map<EventListenerOrEventListenerObject, Map<boolean, AddEventListenerOptions>>();
  #destroyed = false;

  constructor(
    token: unknown,
    id: number,
    adapterInfo: GPUAdapterInfo,
    descriptor: GPUDeviceDescriptor,
    owned = true,
  ) {
    super();
    internal(token);
    this[HANDLE] = id;
    wrappers.set(id, weakly(this));
    this.label = descriptor.label ?? "";
    this.#adapterInfo = adapterInfo;
    this.#features = new GPUSupportedFeatures(INTERNAL, call(() => WgpuDevice.features(id)));
    this.#limits = new GPUSupportedLimits(
      INTERNAL,
      call(() => WgpuDevice.limits(id)) as Record<string, number>,
    );
    this.#queue = new GPUQueue(INTERNAL, this, descriptor.defaultQueue?.label);
    this.#lost = new Promise((resolve) => {
      this.#resolveLost = resolve;
    });
    const self = weakly(this);
    WgpuDevice.onUncapturedError(id, (kind, message) => {
      const device = self.deref();
      if (device) device.#uncaptured(kind, message);
    });
    WgpuDevice.onLost(id, (reason, message) => {
      const device = self.deref();
      if (device) device.#lose(reason, message);
    });
    void WgpuDevice.watch(id);
    if (owned) deviceFinalizer?.register(this, id);
  }

  get features(): GPUSupportedFeatures {
    return this.#features;
  }

  get limits(): GPUSupportedLimits {
    return this.#limits;
  }

  get adapterInfo(): GPUAdapterInfo {
    return this.#adapterInfo;
  }

  get queue(): GPUQueue {
    return this.#queue;
  }

  get lost(): Promise<GPUDeviceLostInfo> {
    return this.#lost;
  }

  destroy(): undefined {
    if (this.#destroyed) return undefined;
    this.#destroyed = true;
    call(() => WgpuDevice.destroy(this[HANDLE]));
    this.#lose("destroyed", "");
    return undefined;
  }

  createBuffer(descriptor: GPUBufferDescriptor): GPUBuffer {
    return createBuffer(this, descriptor);
  }

  createTexture(descriptor: GPUTextureDescriptor): GPUTexture {
    return createTexture(this, descriptor);
  }

  createSampler(descriptor?: GPUSamplerDescriptor): GPUSampler {
    return createSampler(this, descriptor);
  }

  importExternalTexture(
    descriptor: GPUExternalTextureDescriptor | GPUNativeExternalTextureDescriptor,
  ): GPUExternalTexture {
    return importExternalTexture(this, descriptor);
  }

  importSharedTextureMemory(descriptor: GPUSharedTextureMemoryDescriptor): GPUSharedTextureMemory {
    return importSharedTextureMemory(this, descriptor);
  }

  importSharedFence(_descriptor: GPUSharedFenceDescriptor): GPUSharedFence {
    return unsupported("GPUDevice.importSharedFence (wgpu has no shared fences)");
  }

  forceLossForTesting(): undefined {
    call(() => WgpuDevice.forceLoss(this[HANDLE]));
    return undefined;
  }

  createBindGroupLayout(descriptor: GPUBindGroupLayoutDescriptor): GPUBindGroupLayout {
    return createBindGroupLayout(this, descriptor);
  }

  createPipelineLayout(descriptor: GPUPipelineLayoutDescriptor): GPUPipelineLayout {
    return createPipelineLayout(this, descriptor);
  }

  createBindGroup(descriptor: GPUBindGroupDescriptor): GPUBindGroup {
    return createBindGroup(this, descriptor);
  }

  createShaderModule(descriptor: GPUShaderModuleDescriptor): GPUShaderModule {
    return createShaderModule(this, descriptor);
  }

  createComputePipeline(descriptor: GPUComputePipelineDescriptor): GPUComputePipeline {
    return createComputePipeline(this, descriptor);
  }

  createRenderPipeline(descriptor: GPURenderPipelineDescriptor): GPURenderPipeline {
    return createRenderPipeline(this, descriptor);
  }

  createComputePipelineAsync(descriptor: GPUComputePipelineDescriptor): Promise<GPUComputePipeline> {
    return createComputePipelineAsync(this, descriptor);
  }

  createRenderPipelineAsync(descriptor: GPURenderPipelineDescriptor): Promise<GPURenderPipeline> {
    return createRenderPipelineAsync(this, descriptor);
  }

  createCommandEncoder(descriptor?: GPUCommandEncoderDescriptor): GPUCommandEncoder {
    return createCommandEncoder(this, descriptor);
  }

  createRenderBundleEncoder(descriptor: GPURenderBundleEncoderDescriptor): GPURenderBundleEncoder {
    return createRenderBundleEncoder(this, descriptor);
  }

  createQuerySet(descriptor: GPUQuerySetDescriptor): GPUQuerySet {
    return createQuerySet(this, descriptor);
  }

  pushErrorScope(filter: GPUErrorFilter): undefined {
    call(() => WgpuDevice.pushErrorScope(this[HANDLE], filter));
    return undefined;
  }

  popErrorScope(): Promise<GPUError | null> {
    try {
      const caught = call(() => WgpuDevice.popErrorScope(this[HANDLE])) as {
        kind: string;
        message: string;
      } | null;
      return Promise.resolve(caught ? gpuError(caught.kind, caught.message) : null);
    } catch (error) {
      return Promise.reject(error);
    }
  }

  get onuncapturederror(): UncapturedErrorHandler {
    return this.#handler;
  }

  set onuncapturederror(handler: UncapturedErrorHandler) {
    if (this.#handlerListener) super.removeEventListener("uncapturederror", this.#handlerListener);
    this.#handler = typeof handler === "function" ? handler : null;
    this.#handlerListener = undefined;
    if (this.#handler) {
      const handle = this.#handler;
      this.#handlerListener = (event) =>
        handle.call(this as unknown as SpecGPUDevice, event as unknown as SpecGPUUncapturedErrorEventLike);
      super.addEventListener("uncapturederror", this.#handlerListener);
    }
  }

  override addEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject | null,
    options?: AddEventListenerOptions | boolean,
  ): void {
    if (type === "uncapturederror" && listener) {
      const { capture = false, ...rest } = typeof options === "object" ? options : { capture: options };
      const registered = this.#listeners.get(listener) ?? new Map<boolean, AddEventListenerOptions>();
      if (!registered.has(capture) || registered.get(capture)?.signal?.aborted) registered.set(capture, rest);
      this.#listeners.set(listener, registered);
    }
    super.addEventListener(type, listener, options);
  }

  override removeEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject | null,
    options?: { capture?: boolean } | boolean,
  ): void {
    if (type === "uncapturederror" && listener) {
      const capture = typeof options === "object" ? (options.capture ?? false) : (options ?? false);
      this.#forget(listener, capture);
    }
    super.removeEventListener(type, listener, options);
  }

  #forget(listener: EventListenerOrEventListenerObject, capture: boolean): void {
    const registered = this.#listeners.get(listener);
    registered?.delete(capture);
    if (registered?.size === 0) this.#listeners.delete(listener);
  }

  #hearing(): boolean {
    let hearing = this.#handler !== null;
    for (const [listener, registered] of this.#listeners) {
      for (const [capture, { once, signal }] of registered) {
        if (!signal?.aborted) hearing = true;
        if (once || signal?.aborted) this.#forget(listener, capture);
      }
    }
    return hearing;
  }

  drainErrors(): void {
    let drained: {
      errors: { kind: string; message: string }[];
      lost: { reason: string; message: string } | null;
    } | null;
    try {
      drained = WgpuDevice.drain(this[HANDLE]) as {
        errors: { kind: string; message: string }[];
        lost: { reason: string; message: string } | null;
      } | null;
    } catch (error) {
      throw translate(error);
    }
    if (!drained) return;
    const { errors, lost } = drained;
    for (let i = 0; i < errors.length; i++) {
      this.#uncaptured(errors[i].kind, errors[i].message);
    }
    if (lost && this.#resolveLost !== undefined) this.#lose(lost.reason, lost.message);
  }

  #uncaptured(kind: string, message: string): void {
    const error = gpuError(kind, message);
    const event = new GPUUncapturedErrorEvent("uncapturederror", { error, cancelable: true });
    const hearing = this.#hearing();
    this.dispatchEvent(event);
    if (!hearing) {
      console.warn(`[nsh-webgpu] uncaptured ${kind} error: ${message}`);
    }
  }

  #lose(reason: string, message: string): void {
    const resolve = this.#resolveLost;
    if (!resolve) return;
    this.#resolveLost = undefined;
    resolve(lostInfo(reason, message));
  }

  get [Symbol.toStringTag](): string {
    return "GPUDevice";
  }
}

type SpecGPUUncapturedErrorEventLike = Parameters<NonNullable<UncapturedErrorHandler>>[0];
