import { call, translate, WgpuCanvasContext } from "../internal/native";
import { INTERNAL, handleOf, internal } from "../internal/object";
import type { SpecGPUCanvasContext } from "../types/spec";
import type { GPUDevice } from "./GPUDevice";
import { type GPUTexture, wrapCanvasTexture } from "./GPUTexture";

const RENDER_ATTACHMENT = 0x10;
const VERSION_CHANGED_BIT = 4_294_967_296;

export interface MountedColorSpace {
  colorSpace: PredefinedColorSpace;
  toneMappingMode: GPUCanvasToneMappingMode;
}

interface Shared {
  configuration: GPUCanvasConfigurationOut | null;
  device: GPUDevice | null;
  current: { id: number; texture: GPUTexture } | null;
  mounted: MountedColorSpace | null;
  warned: boolean;
  viewVersion: number;
  viewWidth: number;
  viewHeight: number;
}

const shared = new Map<number, Shared>();

const released =
  typeof FinalizationRegistry === "function"
    ? new FinalizationRegistry<number>((contextId) => {
        try {
          call(() => WgpuCanvasContext.release(contextId));
        } catch {
        }
      })
    : undefined;

function stateOf(contextId: number): Shared {
  let state = shared.get(contextId);
  if (!state) {
    state = {
      configuration: null,
      device: null,
      current: null,
      mounted: null,
      warned: false,
      viewVersion: 0,
      viewWidth: 0,
      viewHeight: 0,
    };
    shared.set(contextId, state);
  }
  return state;
}

export function setMountedColorSpace(contextId: number, mounted: MountedColorSpace): void {
  stateOf(contextId).mounted = mounted;
}

export function forgetContext(contextId: number): void {
  shared.delete(contextId);
  const retry = retries.get(contextId);
  if (retry !== undefined) clearTimeout(retry);
  retries.delete(contextId);
}

const retries = new Map<number, ReturnType<typeof setTimeout>>();

const RETRY_MS = 100;

export function showWaiting(contextId: number, waiting = call(() => WgpuCanvasContext.showWaiting(contextId))): void {
  if (!waiting || retries.has(contextId)) return;
  retries.set(
    contextId,
    setTimeout(() => {
      retries.delete(contextId);
      showWaiting(contextId);
    }, RETRY_MS),
  );
}

function pixels(value: number): number {
  const n = Math.trunc(Number(value));
  return n > 0 && Number.isFinite(n) ? n : 0;
}

export class CanvasElement {
  #width = 0;
  #height = 0;
  clientWidth: number;
  clientHeight: number;
  readonly #contextId: number;

  constructor(token: unknown, contextId: number, width: number, height: number) {
    internal(token);
    this.#contextId = contextId;
    this.width = width;
    this.height = height;
    this.clientWidth = width;
    this.clientHeight = height;
  }

  get width(): number {
    return this.#width;
  }
  set width(value: number) {
    this.#width = pixels(value);
  }

  get height(): number {
    return this.#height;
  }
  set height(value: number) {
    this.#height = pixels(value);
  }

  get surface(): bigint {
    return BigInt(nativeSurface(this.#contextId).surface);
  }

  addEventListener(_type: string, _listener: unknown): void {}
  removeEventListener(_type: string, _listener: unknown): void {}
  dispatchEvent(_event: unknown): boolean {
    return true;
  }
  setPointerCapture(_pointerId: number): void {}
  releasePointerCapture(_pointerId: number): void {}

  get [Symbol.toStringTag](): string {
    return "Canvas";
  }
}

export function nativeSurface(contextId: number): {
  surface: string;
  width: number;
  height: number;
  scale: number;
} {
  return call(() => WgpuCanvasContext.nativeSurface(contextId)) as {
    surface: string;
    width: number;
    height: number;
    scale: number;
  };
}

export class GPUCanvasContext implements SpecGPUCanvasContext {
  declare readonly __brand: "GPUCanvasContext";
  readonly #canvas: CanvasElement;
  readonly #contextId: number;
  readonly #state: Shared;

  constructor(token: unknown, canvas: CanvasElement, contextId: number) {
    internal(token);
    this.#canvas = canvas;
    this.#contextId = contextId;
    this.#state = stateOf(contextId);
    call(() => WgpuCanvasContext.make(contextId));
    released?.register(this, contextId);
  }

  get canvas(): HTMLCanvasElement & CanvasElement {
    return this.#canvas as HTMLCanvasElement & CanvasElement;
  }

  configure(configuration: GPUCanvasConfiguration): undefined {
    const device = configuration.device;
    const deviceId = handleOf(device, "GPUDevice");
    const viewFormats = Array.from(configuration.viewFormats ?? []);
    const colorSpace = configuration.colorSpace ?? "srgb";
    const toneMapping = { mode: configuration.toneMapping?.mode ?? "standard" };
    const alphaMode = configuration.alphaMode ?? "opaque";
    const usage = configuration.usage ?? RENDER_ATTACHMENT;
    call(() =>
      WgpuCanvasContext.configure(this.#contextId, {
        device: deviceId,
        format: configuration.format,
        usage,
        viewFormats,
        colorSpace,
        toneMapping,
        alphaMode,
        width: Math.max(1, Math.floor(this.#canvas.width)),
        height: Math.max(1, Math.floor(this.#canvas.height)),
      }),
    );
    const state = this.#state;
    state.device = device as unknown as GPUDevice;
    state.current = null;
    state.configuration = {
      device,
      format: configuration.format,
      usage,
      viewFormats,
      colorSpace,
      toneMapping,
      alphaMode,
    };
    const mounted = state.mounted;
    if (
      mounted &&
      !state.warned &&
      (mounted.colorSpace !== colorSpace || mounted.toneMappingMode !== toneMapping.mode)
    ) {
      state.warned = true;
      console.warn(
        `[WebGPU] configure() asks for colorSpace "${colorSpace}" and toneMapping "${toneMapping.mode}", ` +
          `but the canvas was mounted with colorSpace "${mounted.colorSpace}" and toneMapping ` +
          `"${mounted.toneMappingMode}". On iOS and macOS these come from the colorSpace and toneMapping ` +
          "props of the Canvas, read when it mounts: pass the same values there.",
      );
    }
    return undefined;
  }

  unconfigure(): undefined {
    call(() => WgpuCanvasContext.unconfigure(this.#contextId));
    const state = this.#state;
    state.configuration = null;
    state.device = null;
    state.current = null;
    return undefined;
  }

  getConfiguration(): GPUCanvasConfigurationOut | null {
    const configuration = this.#state.configuration;
    if (!configuration) return null;
    return {
      ...configuration,
      viewFormats: [...configuration.viewFormats],
      toneMapping: { ...configuration.toneMapping },
    };
  }

  getCurrentTexture(): GPUTexture {
    const width = Math.max(1, Math.floor(this.#canvas.width));
    const height = Math.max(1, Math.floor(this.#canvas.height));
    const state = this.#state;
    let packed: number;
    try {
      packed = WgpuCanvasContext.getCurrentTextureWithVersion(this.#contextId, width, height, state.viewVersion);
    } catch (error) {
      throw translate(error);
    }
    const changed = packed >= VERSION_CHANGED_BIT;
    const id = changed ? packed - VERSION_CHANGED_BIT : packed;
    if (state.current?.id === id) return state.current.texture;
    const configuration = state.configuration;
    const device = state.device;
    if (!configuration || !device) {
      throw new DOMException("getCurrentTexture() called on a canvas context that is not configured", "InvalidStateError");
    }
    const texture = wrapCanvasTexture(
      device,
      id,
      width,
      height,
      configuration.format,
      configuration.usage,
      configuration.viewFormats,
    );
    state.current = { id, texture };
    if (changed) {
      let view: number[] | null;
      try {
        view = WgpuCanvasContext.nativeSize(this.#contextId, state.viewVersion);
      } catch (error) {
        throw translate(error);
      }
      if (view) [state.viewVersion, state.viewWidth, state.viewHeight] = view;
    }
    if (state.viewWidth > 0 && state.viewHeight > 0) {
      this.#canvas.clientWidth = state.viewWidth;
      this.#canvas.clientHeight = state.viewHeight;
    }
    return texture;
  }

  present(): void {
    let waiting: boolean;
    try {
      waiting = WgpuCanvasContext.present(this.#contextId);
    } catch (error) {
      throw translate(error);
    }
    this.#state.current = null;
    showWaiting(this.#contextId, waiting);
  }

  get [Symbol.toStringTag](): string {
    return "GPUCanvasContext";
  }
}

export function makeCanvasContext(contextId: number, width: number, height: number): GPUCanvasContext {
  const canvas = new CanvasElement(INTERNAL, contextId, width, height);
  return new GPUCanvasContext(INTERNAL, canvas, contextId);
}
