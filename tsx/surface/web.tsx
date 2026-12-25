import { platform, View, type JSX } from "nsh";
import type { CanvasStats } from "../types";

export interface WebNativeCanvas {
  surface: bigint;
  width: number;
  height: number;
  clientWidth: number;
  clientHeight: number;
  addEventListener: (...args: unknown[]) => void;
  removeEventListener: (...args: unknown[]) => void;
  dispatchEvent: (...args: unknown[]) => boolean;
  setPointerCapture: (...args: unknown[]) => void;
  releasePointerCapture: (...args: unknown[]) => void;
}

export type WebCanvasContext = GPUCanvasContext & { present: () => void };

export function isWeb(): boolean {
  return platform.os === "web";
}

export function contextIdToId(contextId: number): string {
  return "rnwgpu-canvas-" + contextId;
}

export interface DomStyle {
  [name: string]: string;
}
export interface DomElement {
  readonly parentElement?: DomElement | null;
  readonly width?: number;
  readonly height?: number;
  readonly clientWidth: number;
  readonly clientHeight: number;
  readonly style: DomStyle;
  id: string;
  appendChild(child: DomElement): void;
  getAttribute(name: string): string | null;
  setAttribute(name: string, value: string): void;
  getContext(name: "webgpu"): object | null;
  addEventListener(...args: unknown[]): void;
  removeEventListener(...args: unknown[]): void;
  dispatchEvent(...args: unknown[]): boolean;
  setPointerCapture(...args: unknown[]): void;
  releasePointerCapture(...args: unknown[]): void;
}
interface DomDocument {
  getElementById(id: string): DomElement | null;
  querySelector(selector: string): DomElement | null;
  createElement(tag: "canvas"): DomElement;
}
export interface PixelSizeEntry {
  readonly devicePixelContentBoxSize?: readonly { inlineSize: number; blockSize: number }[];
  readonly contentRect: { width: number; height: number };
}
export interface PixelSizeObserver {
  observe(element: DomElement, options?: { box: "device-pixel-content-box" }): void;
  disconnect(): void;
}
interface DomGlobals {
  document?: DomDocument;
  ResizeObserver?: new (callback: (entries: readonly PixelSizeEntry[]) => void) => PixelSizeObserver;
  devicePixelRatio?: number;
  navigator?: { gpu?: GPU };
  parent?: DomGlobals;
}

const globals = globalThis as unknown as DomGlobals;

export function page(): DomGlobals {
  try {
    const parent = globals.parent;
    if (parent && parent !== globals && parent.document) return parent;
  } catch {
  }
  return globals;
}

const BROWSER_GPU: GPU | null = isWeb() ? (page().navigator?.gpu ?? globals.navigator?.gpu ?? null) : null;

export function hasPage(): boolean {
  return page().document !== undefined;
}

export function browserGPU(): GPU | null {
  return BROWSER_GPU;
}

export function webCanvas(contextId: number): DomElement | null {
  return canvasIn(contextIdToId(contextId));
}

function canvasIn(id: string): DomElement | null {
  const document = page().document;
  if (!document) return null;
  const existing = document.getElementById(id);
  if (existing) return existing;
  const host = document.querySelector(`[data-testid="${id}"]`);
  if (!host) return null;
  const canvas = document.createElement("canvas");
  canvas.id = id;
  canvas.style.display = "block";
  canvas.style.position = "absolute";
  canvas.style.left = "0";
  canvas.style.top = "0";
  canvas.style.width = "100%";
  canvas.style.height = "100%";
  host.appendChild(canvas);
  return canvas;
}

export interface WebCanvasViewProps {
  contextId: number;
  onCanvas?: () => void;
}

export function WebCanvasView(props: WebCanvasViewProps): JSX.Element {
  return <CanvasHost id={contextIdToId(props.contextId)} onCanvas={() => props.onCanvas?.()} />;
}

export function CanvasHost(props: { id: string; onCanvas: (canvas: DomElement) => void }): JSX.Element {
  let state: "idle" | "looking" | "made" = "idle";
  const look = (tries: number) => {
    const canvas = canvasIn(props.id);
    if (canvas) {
      state = "made";
      props.onCanvas(canvas);
    } else if (tries > 0 && page().document) {
      setTimeout(() => look(tries - 1), 16);
    } else {
      state = "idle";
    }
  };
  return (
    <View
      testID={props.id}
      style={{ flex: 1, alignSelf: "stretch", overflow: "hidden" }}
      onLayout={() => {
        if (state !== "idle") return;
        state = "looking";
        look(60);
      }}
    />
  );
}

let nextContextId = 1;

export function allocateContextIdWeb(): number {
  return nextContextId++;
}

export function getNativeSurfaceWeb(contextId: number): WebNativeCanvas {
  const canvas = webCanvas(contextId);
  const width = canvas?.clientWidth ?? 0;
  const height = canvas?.clientHeight ?? 0;
  const noop = () => {};
  return {
    surface: BigInt(contextId),
    width,
    height,
    clientWidth: width,
    clientHeight: height,
    addEventListener: canvas ? canvas.addEventListener.bind(canvas) : noop,
    removeEventListener: canvas ? canvas.removeEventListener.bind(canvas) : noop,
    dispatchEvent: canvas ? canvas.dispatchEvent.bind(canvas) : () => false,
    setPointerCapture: canvas ? canvas.setPointerCapture.bind(canvas) : noop,
    releasePointerCapture: canvas ? canvas.releasePointerCapture.bind(canvas) : noop,
  };
}

// why: getStats() must never claim an unconfigured canvas via getContext("webgpu") or resize it.
const configuredContexts = new WeakMap<DomElement, object>();

interface ConfiguredContext {
  getConfiguration?: () => { format: GPUTextureFormat } | null;
}

export function getCanvasStatsWeb(contextId: number): CanvasStats {
  const canvas = page().document?.getElementById(contextIdToId(contextId)) ?? null;
  const config = canvas ? (configuredContexts.get(canvas) as ConfiguredContext | undefined)?.getConfiguration?.() : null;
  const timestamp = performance.now();
  if (!canvas || !config) {
    return { timestamp, frames: null, surface: null };
  }
  const width = canvas.width ?? 0;
  const height = canvas.height ?? 0;
  return {
    timestamp,
    frames: null,
    surface: {
      pixelWidth: width,
      pixelHeight: height,
      format: config.format,
      bytesPerBuffer: width * height * (config.format === "rgba16float" ? 8 : 4),
      attached: true,
    },
  };
}

export function makeWebGPUCanvasContextWeb(
  contextId: number,
  width: number,
  height: number,
): WebCanvasContext | null {
  const canvas = webCanvas(contextId);
  if (!canvas) return null;
  const dpr = page().devicePixelRatio || 1;
  const pixelWidth = String(Math.round(width * dpr));
  const pixelHeight = String(Math.round(height * dpr));
  if (canvas.getAttribute("width") !== pixelWidth || canvas.getAttribute("height") !== pixelHeight) {
    canvas.setAttribute("width", pixelWidth);
    canvas.setAttribute("height", pixelHeight);
  }
  const context = canvas.getContext("webgpu");
  if (!context) return null;
  configuredContexts.set(canvas, context);
  return Object.assign(context, { present: () => {} }) as unknown as WebCanvasContext;
}
