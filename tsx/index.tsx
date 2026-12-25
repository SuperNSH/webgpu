/// <reference path="./types/webgpu.d.ts" />
/// <reference path="./types/dom.d.ts" />

import "./surface/web";
import { installWebGPU } from "./install";
import type {
  GPUCopyExternalNativeFrameSourceInfo,
  GPUDawnTogglesDescriptor,
  GPUDrawElementImageDestination,
  GPUDrawElementImageSource,
  GPUNativeExternalTextureDescriptor,
  GPUSharedFence,
  GPUSharedFenceDescriptor,
  GPUSharedTextureMemory,
  GPUSharedTextureMemoryDescriptor,
} from "./types";

export { GPU } from "./api/GPU";
export { GPUAdapter } from "./api/GPUAdapter";
export { GPUAdapterInfo } from "./api/GPUAdapterInfo";
export { GPUBindGroup } from "./api/GPUBindGroup";
export { GPUBindGroupLayout } from "./api/GPUBindGroupLayout";
export { GPUBuffer } from "./api/GPUBuffer";
export { GPUCanvasContext } from "./api/GPUCanvasContext";
export { GPUCommandBuffer } from "./api/GPUCommandBuffer";
export { GPUCommandEncoder } from "./api/GPUCommandEncoder";
export { GPUComputePassEncoder } from "./api/GPUComputePassEncoder";
export { GPUComputePipeline } from "./api/GPUComputePipeline";
export { GPUDevice } from "./api/GPUDevice";
export { GPUExternalTexture } from "./api/GPUExternalTexture";
export { GPUPipelineLayout } from "./api/GPUPipelineLayout";
export { GPUQuerySet } from "./api/GPUQuerySet";
export { GPUQueue } from "./api/GPUQueue";
export { GPURenderBundle } from "./api/GPURenderBundle";
export { GPURenderBundleEncoder } from "./api/GPURenderBundleEncoder";
export { GPURenderPassEncoder } from "./api/GPURenderPassEncoder";
export { GPURenderPipeline } from "./api/GPURenderPipeline";
export { GPUSampler } from "./api/GPUSampler";
export { GPUCompilationInfo, GPUCompilationMessage, GPUShaderModule } from "./api/GPUShaderModule";
export { GPUSupportedFeatures, WGSLLanguageFeatures } from "./api/GPUSupportedFeatures";
export { GPUSupportedLimits } from "./api/GPUSupportedLimits";
export { GPUTexture } from "./api/GPUTexture";
export { GPUTextureView } from "./api/GPUTextureView";
export { GPUBufferUsage, GPUColorWrite, GPUMapMode, GPUShaderStage, GPUTextureUsage } from "./api/constants";
export {
  GPUDeviceLostInfo,
  GPUError,
  GPUInternalError,
  GPUOutOfMemoryError,
  GPUPipelineError,
  GPUUncapturedErrorEvent,
  GPUValidationError,
} from "./api/errors";

export * from "./Canvas";
export * from "./NativeBufferView";
export * from "./Offscreen";
export * from "./hooks";
export * from "./GPUDeviceProvider";
export * from "./importDevice";
export * from "./getGpuMemory";
export * from "./purgeGpuResources";
export * from "./video";
export * from "./formats";
export * from "./types";
export { WebGPUModule } from "./WebGPUModule";
export { installWebGPU } from "./install";
export { requestAnimationFrame, cancelAnimationFrame } from "./animationFrame";

installWebGPU();

declare global {
  interface GPUTexture {
    readonly nativePointer: bigint;
  }

  interface GPUDevice {
    importExternalTexture(descriptor: GPUNativeExternalTextureDescriptor): GPUExternalTexture;
    importSharedTextureMemory(descriptor: GPUSharedTextureMemoryDescriptor): GPUSharedTextureMemory;
    importSharedFence(descriptor: GPUSharedFenceDescriptor): GPUSharedFence;
  }

  interface GPUQueue {
    drawElementImageToTexture(
      source: GPUDrawElementImageSource,
      destination: GPUDrawElementImageDestination,
    ): Promise<void>;
    copyExternalImageToTexture(
      source: GPUCopyExternalNativeFrameSourceInfo,
      destination: GPUCopyExternalImageDestInfo,
      copySize: GPUExtent3DStrict,
    ): undefined;
  }

  interface GPUDeviceDescriptor {
    dawnToggles?: GPUDawnTogglesDescriptor;
    implicitDeviceSynchronization?: boolean;
  }

  interface GPUExternalTextureDescriptor {
    rotation?: 0 | 90 | 180 | 270;
    mirrored?: boolean;
  }

  interface GPUExternalTexture {
    destroy(): void;
  }
}
