import { cleanup, effect, type JSX, split, View } from "nsh";
import type { NativeBufferResizeMode, NativeBufferViewProps } from "../NativeBufferView";
import { CanvasHost, type DomElement, type DomStyle, page, type PixelSizeEntry, type PixelSizeObserver } from "./web";

interface Context2D {
  globalCompositeOperation: string;
  drawImage(source: unknown, x: number, y: number, width: number, height: number): void;
}
export interface BufferCanvas {
  width: number;
  height: number;
  readonly style: DomStyle;
  getContext(name: "2d"): Context2D | null;
}

interface SizedSource {
  displayWidth?: number;
  displayHeight?: number;
  videoWidth?: number;
  videoHeight?: number;
  naturalWidth?: number;
  naturalHeight?: number;
  width?: number | { baseVal: { value: number } };
  height?: number | { baseVal: { value: number } };
}

export function nativeBufferViewIdToId(viewId: number): string {
  return "rnwgpu-native-buffer-view-" + viewId;
}

const inPixels = (length: SizedSource["width"]): number =>
  typeof length === "object" ? length.baseVal.value : (length ?? 0);

// why: NSH's web player runs the app in an iframe, so `instanceof` fails on the page's objects.
function sizeOfImageSource(source: SizedSource): { width: number; height: number } {
  if (source.displayWidth !== undefined) return { width: source.displayWidth, height: source.displayHeight ?? 0 };
  if (source.videoWidth !== undefined) return { width: source.videoWidth, height: source.videoHeight ?? 0 };
  if (source.naturalWidth !== undefined) return { width: source.naturalWidth, height: source.naturalHeight ?? 0 };
  return { width: inPixels(source.width), height: inPixels(source.height) };
}

const pixelRatio = (): number => page().devicePixelRatio || 1;

function fit({ width, height, style }: BufferCanvas, mode: NativeBufferResizeMode, dpr: number): void {
  if (mode === "topLeft") {
    style.width = `${width / dpr}px`;
    style.height = `${height / dpr}px`;
    style.objectFit = "fill";
    return;
  }
  style.width = "100%";
  style.height = "100%";
  style.objectFit = mode === "contain" || mode === "cover" ? mode : "fill";
}

export function createCanvasFitter(): (canvas: BufferCanvas, mode: NativeBufferResizeMode) => void {
  let lastW = -1;
  let lastH = -1;
  let lastMode: NativeBufferResizeMode | undefined;
  let lastDpr = -1;
  return (canvas, mode) => {
    const w = canvas.width;
    const h = canvas.height;
    const dpr = pixelRatio();
    if (w === lastW && h === lastH && mode === lastMode && dpr === lastDpr) return;
    lastW = w;
    lastH = h;
    lastMode = mode;
    lastDpr = dpr;
    fit(canvas, mode, dpr);
  };
}

function draw(frame: unknown, canvas: BufferCanvas | null): void {
  const source = typeof frame === "object" ? (frame as SizedSource | null) : null;
  const { width, height } = source === null ? { width: 0, height: 0 } : sizeOfImageSource(source);
  if (!(width > 0) || !(height > 0)) {
    throw new Error(
      "NativeBufferView.present: on the web, the frame is a canvas image source (an ImageBitmap, a canvas, a VideoFrame, an image or a video) that has a size",
    );
  }
  if (!canvas) return;
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  const context = canvas.getContext("2d");
  if (!context) return;
  context.globalCompositeOperation = "copy";
  context.drawImage(source, 0, 0, width, height);
}

function pixelSizeOf(entry: PixelSizeEntry): { width: number; height: number } {
  const box = entry.devicePixelContentBoxSize?.[0];
  if (box) return { width: box.inlineSize, height: box.blockSize };
  return {
    width: Math.round(entry.contentRect.width * pixelRatio()),
    height: Math.round(entry.contentRect.height * pixelRatio()),
  };
}

function observePixelSize(
  element: DomElement,
  onSize: (size: { width: number; height: number }) => void,
): PixelSizeObserver | null {
  const { ResizeObserver } = page();
  if (!ResizeObserver) return null;
  let width = 0;
  let height = 0;
  const observer = new ResizeObserver((entries) => {
    const entry = entries[entries.length - 1];
    if (!entry) return;
    const size = pixelSizeOf(entry);
    if (size.width <= 0 || size.height <= 0 || (size.width === width && size.height === height)) return;
    ({ width, height } = size);
    onSize(size);
  });
  try {
    observer.observe(element, { box: "device-pixel-content-box" });
  } catch {
    // why: Safari throws on device-pixel-content-box.
    observer.observe(element);
  }
  return observer;
}

let nextViewId = 1;

export function WebNativeBufferView(props: NativeBufferViewProps): JSX.Element {
  const viewId = nextViewId++;
  const [own, rest] = split(props, ["ref", "resizeMode", "onPixelSizeChange", "children"]);
  let canvas: BufferCanvas | null = null;
  let observer: PixelSizeObserver | null = null;
  let gone = false;
  let mode: NativeBufferResizeMode = "stretch";
  const fitCanvas = createCanvasFitter();
  const refit = () => {
    if (canvas) fitCanvas(canvas, mode);
  };
  effect(() => {
    mode = own.resizeMode ?? "stretch";
    refit();
  });
  cleanup(() => {
    gone = true;
    canvas = null;
    observer?.disconnect();
  });
  const mount = (made: DomElement) => {
    if (gone) return;
    canvas = made as unknown as BufferCanvas;
    made.style.pointerEvents = "none";
    refit();
    own.ref?.({
      viewId,
      present: (frame) => {
        draw(frame, canvas);
        refit();
      },
    });
    const host = made.parentElement;
    if (!host) return;
    observer = observePixelSize(host, (size) => {
      refit();
      own.onPixelSizeChange?.(size);
    });
  };
  return (
    <View {...rest}>
      <CanvasHost id={nativeBufferViewIdToId(viewId)} onCanvas={mount} />
    </View>
  );
}
