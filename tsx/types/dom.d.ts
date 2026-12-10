interface EventListenerOptions {
  capture?: boolean;
}
interface HTMLCanvasElement {
  width: number;
  height: number;
}
interface HTMLImageElement {}
interface OffscreenCanvas {
  width: number;
  height: number;
}
interface ImageBitmap {
  readonly width: number;
  readonly height: number;
  close(): void;
}
interface ImageData {
  readonly width: number;
  readonly height: number;
  readonly data: Uint8ClampedArray;
}
interface VideoFrame {}
type CanvasImageSource =
  | HTMLCanvasElement
  | HTMLImageElement
  | HTMLVideoElement
  | ImageBitmap
  | OffscreenCanvas
  | VideoFrame;
type PredefinedColorSpace = "srgb" | "display-p3";
type AllowSharedBufferSource = ArrayBuffer | ArrayBufferView;
interface Navigator {}
interface WorkerNavigator {}
declare var navigator: Navigator;
interface ImageBitmapOptions {
  colorSpaceConversion?: "default" | "none";
  imageOrientation?: "from-image" | "flipY" | "none";
  premultiplyAlpha?: "default" | "none" | "premultiply";
  resizeHeight?: number;
  resizeQuality?: "high" | "low" | "medium" | "pixelated";
  resizeWidth?: number;
}
type EventListener = (event: Event) => void;

type ImageBitmapSource = ImageBitmap | ImageData | { arrayBuffer(): Promise<ArrayBuffer> };

declare function createImageBitmap(
  image: ArrayBuffer | ArrayBufferView | ImageBitmapSource,
  options?: ImageBitmapOptions,
): Promise<ImageBitmap>;
declare function createImageBitmap(
  image: ArrayBuffer | ArrayBufferView | ImageBitmapSource,
  sx: number,
  sy: number,
  sw: number,
  sh: number,
  options?: ImageBitmapOptions,
): Promise<ImageBitmap>;
