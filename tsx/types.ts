import type { GPUCanvasContext } from "./api/GPUCanvasContext";

type SurfacePointer = bigint;

export interface NativeCanvas {
  surface: SurfacePointer;
  width: number;
  height: number;
  clientWidth: number;
  clientHeight: number;
  addEventListener(type: string, listener: EventListener): void;
  removeEventListener(type: string, listener: EventListener): void;
  dispatchEvent(event: Event): void;
  setPointerCapture(pointerId: number): void;
  releasePointerCapture(pointerId: number): void;
}

export type RNCanvasContext = GPUCanvasContext & {
  present: () => void;
};

export interface CanvasStats {
  readonly timestamp: number;
  readonly frames: {
    readonly timeToFirstFrame: number | null;
    readonly presented: number;
    readonly acquired: number;
    readonly offscreenAcquisitions: number;
    readonly acquireFailures: number;
    readonly presentFailures: number;
    readonly totalAcquisitionTime: number;
    readonly totalPresentationTime: number;
  } | null;
  readonly surface: {
    readonly pixelWidth: number;
    readonly pixelHeight: number;
    readonly format: GPUTextureFormat;
    readonly bytesPerBuffer: number;
    readonly attached: boolean;
  } | null;
}

export interface CanvasRef {
  getContextId: () => number;
  getStats(): CanvasStats;
  getContext(contextName: "webgpu"): RNCanvasContext | null;
  getNativeSurface: () => NativeCanvas;
}

export type NativeBufferPixelFormat = "bgra8" | "nv12" | "rgba8" | "rgbaf16";

export interface NativeBuffer {
  readonly handle: bigint;
  readonly width: number;
  readonly height: number;
  readonly pixelFormat: NativeBufferPixelFormat;
  readonly acquireFenceFd: bigint | null;
  release(): void;
}

export interface NativeBufferColorSpace {
  matrix?: "identity" | "rec601" | "rec709" | "rec2020";
  range?: "identity" | "narrow" | "full";
  primaries?: "srgb" | "rec709" | "rec601" | "rec2020" | "display-p3";
  transfer?: "identity" | "srgb" | "display-p3" | "smpte-170m" | "hlg" | "pq" | "bt-1886";
}

export type GPUExtent2D = { width: number; height: number } | [number, number];

export interface GPUNativeExternalTextureDescriptor extends Omit<GPUExternalTextureDescriptor, "source"> {
  source: NativeBuffer | GPUTexture;
  sourceColorSpace?: NativeBufferColorSpace;
  cropOrigin?: GPUOrigin2D;
  cropSize?: GPUExtent2D;
}

export interface VideoPlayer {
  copyLatestFrame(): NativeBuffer | null;
  play(): void;
  pause(): void;
  release(): void;
  readonly paused: boolean;
  currentTime: number;
  readonly duration: number;
  volume: number;
  loop: boolean;
  readonly videoWidth: number;
  readonly videoHeight: number;
  readonly rotation: 0 | 90 | 180 | 270;
  readonly frameRate: number;
}

export interface GPUCopyExternalNativeFrameSourceInfo {
  source: NativeBuffer;
  origin?: GPUOrigin2D;
  flipY?: boolean;
  rotation?: 0 | 90 | 180 | 270;
  mirrored?: boolean;
}

export interface CreateTestVideoPlayerOptions {
  pixelFormat?: NativeBufferPixelFormat;
}

export type GPUDrawElementImageSourceView = number | { current: unknown } | object;

export interface GPUDrawElementImageSource {
  source: GPUDrawElementImageSourceView;
  sourceX?: number;
  sourceY?: number;
  sourceWidth?: number;
  sourceHeight?: number;
  afterScreenUpdates?: boolean;
}

export interface GPUDrawElementImageDestination extends GPUCopyExternalImageDestInfo {
  size?: GPUExtent3DStrict;
}

export type GPUSharedTextureMemoryDescriptor = {
  label?: string;
} & (
  | {
      source: NativeBuffer;
      handle?: undefined;
    }
  | {
      handle: bigint;
      source?: undefined;
    }
);

export type GPUSharedFenceType = "mtl-shared-event" | "sync-fd" | "vk-semaphore-opaque-fd";

export interface GPUSharedFenceDescriptor {
  type: GPUSharedFenceType;
  handle: bigint;
  label?: string;
}

export interface GPUSharedFenceExportInfo {
  type: GPUSharedFenceType;
  handle: bigint;
}

export interface GPUSharedFence {
  readonly __brand: "GPUSharedFence";
  label: string;
  export(): GPUSharedFenceExportInfo;
  destroy(): void;
}

export interface GPUSharedFenceState {
  fence: GPUSharedFence;
  signaledValue: bigint;
}

export interface GPUSharedTextureMemoryEndAccessState {
  initialized: boolean;
  fences: GPUSharedFenceState[];
}

export interface GPUDawnTogglesDescriptor {
  enabledToggles?: string[];
  disabledToggles?: string[];
}

export interface GPUSharedTextureMemory {
  readonly __brand: "GPUSharedTextureMemory";
  label: string;
  createTexture(descriptor?: GPUTextureDescriptor): GPUTexture;
  beginAccess(texture: GPUTexture, initialized: boolean, fences?: GPUSharedFenceState[]): void;
  endAccess(texture: GPUTexture): GPUSharedTextureMemoryEndAccessState;
  destroy(): void;
}

export interface CreateNativeBufferFromPointerOptions {
  colorSpace?: NativeBufferColorSpace;
}

export type { GPUMemoryHeapInfo } from "./api/GPUAdapterInfo";

export interface GpuMemory {
  readonly textures: number;
  readonly buffers: number;
  readonly msaaTextures: number;
  readonly depthStencilTextures: number;
  readonly allocated: number;
  readonly used: number;
}

export interface CreateNativeBufferOptions {
  format?: "rgba8unorm" | "bgra8unorm" | "rgba16float";
  colorSpace?: PredefinedColorSpace;
}
