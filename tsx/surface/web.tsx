import { platform, View, type JSX } from "nsh";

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

interface DomStyle {
  [name: string]: string;
}
interface DomElement {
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
interface DomGlobals {
  document?: DomDocument;
  devicePixelRatio?: number;
  navigator?: { gpu?: GPU };
  parent?: DomGlobals;
}

const globals = globalThis as unknown as DomGlobals;

function page(): DomGlobals {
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
  const document = page().document;
  if (!document) return null;
  const id = contextIdToId(contextId);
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
  let state: "idle" | "looking" | "made" = "idle";
  const look = (tries: number) => {
    if (webCanvas(props.contextId)) {
      state = "made";
      props.onCanvas?.();
    } else if (tries > 0 && page().document) {
      setTimeout(() => look(tries - 1), 16);
    } else {
      state = "idle";
    }
  };
  return (
    <View
      testID={contextIdToId(props.contextId)}
      style={{ flex: 1, alignSelf: "stretch" }}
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
  return Object.assign(context, { present: () => {} }) as unknown as WebCanvasContext;
}
