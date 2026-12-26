import {
  appInfo,
  cleanup,
  effect,
  type JSX,
  nativeComponent,
  pixelRatio,
  platform,
  signal,
  split,
  untracked,
  View,
  type ViewProps,
} from "nsh";
import { currentWindow, type WindowRef } from "nsh/desktop";
import { forgetContext, makeCanvasContext, nativeSurface, setMountedColorSpace, showWaiting } from "./api/GPUCanvasContext";
import { SURFACE_VERSION } from "./internal/canvasState";
import { call, WgpuCanvasContext } from "./internal/native";
import { allocateContextIdWeb, getCanvasStatsWeb, getNativeSurfaceWeb, isWeb, makeWebGPUCanvasContextWeb, hasPage, WebCanvasView } from "./surface/web";
import type { CanvasRef, CanvasStats, NativeCanvas, RNCanvasContext } from "./types";

export type { CanvasRef, CanvasStats, NativeCanvas, RNCanvasContext } from "./types";

export const CANVAS_COMPONENT = "webgpu.canvas";

export type AndroidBackingView = "TextureView" | "SurfaceView";

export interface AndroidTextureViewProps {
  backingView?: "TextureView";
  opaque?: boolean;
}

export interface AndroidSurfaceViewProps {
  backingView: "SurfaceView";
  opaque?: boolean;
  zOrderOnTop?: boolean;
  zOrderMediaOverlay?: boolean;
}

export type AndroidCanvasProps = AndroidTextureViewProps | AndroidSurfaceViewProps;

export interface CanvasProps extends Omit<ViewProps, "ref" | "android"> {
  android?: AndroidCanvasProps;
  colorSpace?: PredefinedColorSpace;
  toneMapping?: GPUCanvasToneMapping;
  transparent?: boolean;
  ref?: CanvasRefProp;
}

export interface NativeProps extends Omit<ViewProps, "ref"> {
  contextId: number;
  androidBackingView?: AndroidBackingView;
  androidOpaque?: boolean;
  androidZOrderOnTop?: boolean;
  androidZOrderMediaOverlay?: boolean;
  appleDisplayP3?: boolean;
  appleExtendedDynamicRange?: boolean;
  scale?: number;
}

interface NativeCanvasProps {
  contextId: number;
  androidBackingView: AndroidBackingView;
  androidOpaque: boolean;
  androidZOrderOnTop: boolean;
  androidZOrderMediaOverlay: boolean;
  appleDisplayP3: boolean;
  appleExtendedDynamicRange: boolean;
  scale?: number;
}

const WebGPUView = nativeComponent<NativeCanvasProps, {}>(CANVAS_COMPONENT, {
  props: [
    "appleDisplayP3",
    "appleExtendedDynamicRange",
    "androidBackingView",
    "androidOpaque",
    "androidZOrderOnTop",
    "androidZOrderMediaOverlay",
    "contextId",
    "scale",
  ],
});

type AndroidOptions = Partial<{
  backingView: AndroidBackingView;
  opaque: boolean;
  zOrderOnTop: boolean;
  zOrderMediaOverlay: boolean;
}>;

const NOOP = () => {};

const options = (android?: AndroidCanvasProps): AndroidOptions => (android ?? {}) as AndroidOptions;

const resolveBackingView = (android?: AndroidCanvasProps): AndroidBackingView => {
  const { backingView } = options(android);
  return backingView === "SurfaceView" ? backingView : "TextureView";
};

const resolveOpaque = (android?: AndroidCanvasProps): boolean => {
  const { opaque } = options(android);
  return resolveBackingView(android) === "SurfaceView" ? opaque !== false : opaque === true;
};

export function nativeCanvasProps(
  contextId: number,
  props: { android?: AndroidCanvasProps; colorSpace?: PredefinedColorSpace; toneMapping?: GPUCanvasToneMapping },
): NativeCanvasProps {
  const backingView = resolveBackingView(props.android);
  const { zOrderOnTop, zOrderMediaOverlay } = options(props.android);
  const surfaceView = backingView === "SurfaceView";
  return {
    contextId,
    androidBackingView: backingView,
    androidOpaque: resolveOpaque(props.android),
    androidZOrderOnTop: surfaceView && !!zOrderOnTop,
    androidZOrderMediaOverlay: surfaceView && !!zOrderMediaOverlay,
    appleDisplayP3: props.colorSpace === "display-p3",
    appleExtendedDynamicRange: props.toneMapping?.mode === "extended",
  };
}

const warnIgnoredChange = (prop: string, why: string) =>
  console.warn(
    `Ignoring a change of ${prop} on a mounted canvas: ${why} Remount the canvas (give it a new key) to change it.`,
  );

const isDev = (): boolean => {
  try {
    return appInfo().development;
  } catch {
    return false;
  }
};

const androidApiLevel = (): number => Number(platform.version) || 0;

const tryCurrentWindow = (): WindowRef | null => {
  // why: nsh/desktop's currentWindow() throws on web/terminal and outside a render owner.
  try {
    return currentWindow();
  } catch {
    return null;
  }
};

const resolveCanvasScale = (
  os: string,
  win: Pick<WindowRef, "state"> | null,
  fallbackPixelRatio: () => number,
): number | undefined => {
  if (os !== "windows") return undefined;
  const scale = win?.state()?.scaleFactor ?? fallbackPixelRatio();
  return Number.isFinite(scale) && scale > 0 ? scale : undefined;
};

export type CanvasRefProp = CanvasRef | null | ((canvas: CanvasRef | null) => void) | { current: CanvasRef | null };

const setRef = (ref: CanvasRefProp | undefined, canvas: CanvasRef | null, own: CanvasRef) => {
  if (typeof ref === "function") ref(canvas);
  else if (ref && "current" in ref && (canvas !== null || ref.current === own)) ref.current = canvas;
};

function useWarnings(own: {
  android?: AndroidCanvasProps;
  colorSpace?: PredefinedColorSpace;
  toneMapping?: GPUCanvasToneMapping;
}, contextId: number, mount: NativeCanvasProps, mountAndroid: AndroidCanvasProps | undefined): void {
  if (!isDev()) return;
  const os = platform.os;
  let prevAndroid = mountAndroid;
  let prev = mount;
  effect(() => {
    const android = own.android;
    const now = nativeCanvasProps(contextId, { android, colorSpace: own.colorSpace, toneMapping: own.toneMapping });
    untracked(() => {
      if (os === "ios" || os === "macos") {
        const why = "the layer is tagged with it when the canvas mounts.";
        if (now.appleDisplayP3 !== prev.appleDisplayP3) warnIgnoredChange("colorSpace", why);
        if (now.appleExtendedDynamicRange !== prev.appleExtendedDynamicRange) warnIgnoredChange("toneMapping", why);
      }
      if (os === "android") {
        const why = "the backing view is chosen when the canvas mounts.";
        if (resolveBackingView(prevAndroid) !== resolveBackingView(android)) warnIgnoredChange("android.backingView", why);
        const zOrderAtMount = resolveBackingView(mountAndroid) === "SurfaceView" && androidApiLevel() < 30;
        const was = options(prevAndroid);
        const is = options(android);
        if (zOrderAtMount && !!was.zOrderOnTop !== !!is.zOrderOnTop) warnIgnoredChange("android.zOrderOnTop", why);
        if (zOrderAtMount && !!was.zOrderMediaOverlay !== !!is.zOrderMediaOverlay) {
          warnIgnoredChange("android.zOrderMediaOverlay", why);
        }
      }
      prev = now;
      prevAndroid = android;
    });
  });
}

export function Canvas(props: CanvasProps): JSX.Element {
  if (isWeb()) return WebCanvas(props);
  const win = platform.os === "windows" ? tryCurrentWindow() : null;
  const contextId = call(() => WgpuCanvasContext.allocateContextId());
  const [own, rest] = split(props, ["ref", "android", "colorSpace", "toneMapping", "transparent", "children"]);
  const mountAndroid = untracked(
    () => own.android ?? (own.transparent ? ({ backingView: "TextureView" } as AndroidCanvasProps) : undefined),
  );
  const mount = untracked(() =>
    nativeCanvasProps(contextId, {
      android: mountAndroid,
      colorSpace: own.colorSpace,
      toneMapping: own.toneMapping,
    }),
  );
  setMountedColorSpace(contextId, {
    colorSpace: mount.appleDisplayP3 ? "display-p3" : "srgb",
    toneMappingMode: mount.appleExtendedDynamicRange ? "extended" : "standard",
  });
  useWarnings(own, contextId, mount, mountAndroid);

  let layoutWidth = 0;
  let layoutHeight = 0;
  let lastSurface = "0";
  let lastSurfaceId = 0n;
  let mounted = false;
  let gone = false;
  let v = 0;
  const version = signal(0);
  const size = () => {
    if (layoutWidth > 0 || layoutHeight > 0) return { width: layoutWidth, height: layoutHeight };
    const view = nativeSurface(contextId);
    return { width: view.width, height: view.height };
  };

  const canvasRef: CanvasRef = {
    getContextId: () => contextId,
    getStats: (): CanvasStats => call(() => WgpuCanvasContext.getCanvasStats(contextId)) as CanvasStats,
    getNativeSurface: (): NativeCanvas => {
      const view = nativeSurface(contextId);
      if (view.surface !== lastSurface) {
        lastSurface = view.surface;
        lastSurfaceId = BigInt(view.surface);
      }
      const hasViewSize = view.width > 0 || view.height > 0;
      const width = hasViewSize ? view.width : layoutWidth;
      const height = hasViewSize ? view.height : layoutHeight;
      return {
        surface: lastSurfaceId,
        width,
        height,
        clientWidth: width,
        clientHeight: height,
        addEventListener: NOOP,
        removeEventListener: NOOP,
        dispatchEvent: NOOP,
        setPointerCapture: NOOP,
        releasePointerCapture: NOOP,
      } as NativeCanvas;
    },
    getContext(contextName: "webgpu"): RNCanvasContext | null {
      if (contextName !== "webgpu") {
        throw new Error(`[WebGPU] Unsupported context: ${contextName}`);
      }
      if (!mounted) {
        throw new Error("[WebGPU] Cannot get context before mount");
      }
      const { width, height } = size();
      return makeCanvasContext(contextId, width, height);
    },
  };
  Object.defineProperty(canvasRef, SURFACE_VERSION, { value: () => version(), enumerable: false });

  let watch: number | null = null;
  const watchAttach = (frames: number) => {
    if (gone || frames <= 0 || typeof globalThis.requestAnimationFrame !== "function") return;
    watch = globalThis.requestAnimationFrame(() => {
      watch = null;
      if (gone) return;
      if (WgpuCanvasContext.hasSurface(contextId)) {
        showWaiting(contextId);
        version.set(++v);
      } else watchAttach(frames - 1);
    });
  };

  cleanup(() => {
    gone = true;
    mounted = false;
    if (watch !== null) globalThis.cancelAnimationFrame(watch);
    setRef(untracked(() => own.ref), null, canvasRef);
    forgetContext(contextId);
    call(() => WgpuCanvasContext.destroyContext(contextId));
  });

  return (
    <View {...rest}>
      <WebGPUView
        style={{ flex: 1 }}
        onLayout={(e) => {
          const w = e.bounds.size.width;
          const h = e.bounds.size.height;
          const resized = w !== layoutWidth || h !== layoutHeight;
          layoutWidth = w;
          layoutHeight = h;
          if (gone) return;
          let attached = false;
          if (!mounted) {
            mounted = true;
            attached = true;
            setRef(untracked(() => own.ref), canvasRef, canvasRef);
            if (!WgpuCanvasContext.hasSurface(contextId)) watchAttach(120);
          }
          if (attached || resized) version.set(++v);
        }}
        {...mount}
        scale={resolveCanvasScale(platform.os, win, pixelRatio)}
      />
    </View>
  );
}

function WebCanvas(props: CanvasProps): JSX.Element {
  const contextId = allocateContextIdWeb();
  const [own, rest] = split(props, ["ref", "android", "colorSpace", "toneMapping", "transparent", "children"]);
  let mounted = false;
  let gone = false;
  let v = 0;
  const version = signal(0);
  const canvasRef: CanvasRef = {
    getContextId: () => contextId,
    getStats: (): CanvasStats => getCanvasStatsWeb(contextId),
    getNativeSurface: () => getNativeSurfaceWeb(contextId) as unknown as NativeCanvas,
    getContext(contextName: "webgpu"): RNCanvasContext | null {
      if (contextName !== "webgpu") {
        throw new Error(`[WebGPU] Unsupported context: ${contextName}`);
      }
      if (!mounted) {
        throw new Error("[WebGPU] Cannot get context before mount");
      }
      const { width, height } = getNativeSurfaceWeb(contextId);
      return makeWebGPUCanvasContextWeb(contextId, width, height) as unknown as RNCanvasContext | null;
    },
  };
  Object.defineProperty(canvasRef, SURFACE_VERSION, { value: () => version(), enumerable: false });
  cleanup(() => {
    gone = true;
    mounted = false;
    setRef(untracked(() => own.ref), null, canvasRef);
  });
  const mount = () => {
    if (mounted) return;
    mounted = true;
    setRef(untracked(() => own.ref), canvasRef, canvasRef);
  };
  return (
    <View {...rest}>
      <View
        style={{ flex: 1 }}
        onLayout={() => {
          if (gone) return;
          if (!hasPage()) mount();
          version.set(++v);
        }}
      >
        <WebCanvasView
          contextId={contextId}
          onCanvas={() => {
            if (gone) return;
            mount();
            version.set(++v);
          }}
        />
      </View>
    </View>
  );
}
