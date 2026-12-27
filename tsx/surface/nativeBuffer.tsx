import { cleanup, effect, type JSX, pixelRatio, split } from "nsh";
import { Canvas } from "../Canvas";
import { ImageBitmap } from "../imageBitmap";
import { HeldHandle, isMemoryFrame, isNativeBuffer, memoryPixels } from "../internal/frames";
import { unsupported } from "../internal/native";
import type { GPUDevice } from "../api/GPUDevice";
import { importHandle } from "../api/GPUSharedTextureMemory";
import type { GPUTexture } from "../api/GPUTexture";
import type { NativeBufferResizeMode, NativeBufferViewProps, NativeBufferViewRef } from "../NativeBufferView";
import type { CanvasRef, RNCanvasContext } from "../types";

const SHADER = `struct Place { scale: vec2f, shift: vec2f }
@group(0) @binding(0) var<uniform> place: Place;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var image_sampler: sampler;
struct Stage { @builtin(position) position: vec4f, @location(0) uv: vec2f }
@vertex fn vertex_main(@builtin(vertex_index) index: u32) -> Stage {
  let corner = vec2f(f32(index & 1u), f32(index >> 1u));
  let clip = (corner * 2.0 - 1.0) * place.scale + place.shift;
  return Stage(vec4f(clip, 0.0, 1.0), vec2f(corner.x, 1.0 - corner.y));
}
@fragment fn fragment_main(stage: Stage) -> @location(0) vec4f {
  return textureSample(image, image_sampler, stage.uv);
}`;

export function placement(
  mode: NativeBufferResizeMode,
  frame: { width: number; height: number },
  view: { width: number; height: number },
): [number, number, number, number] {
  if (mode === "stretch") return [1, 1, 0, 0];
  if (mode === "topLeft") {
    const x = frame.width / view.width;
    const y = frame.height / view.height;
    return [x, y, x - 1, 1 - y];
  }
  const across = view.width / frame.width;
  const down = view.height / frame.height;
  const scale = mode === "cover" ? Math.max(across, down) : Math.min(across, down);
  return [(frame.width * scale) / view.width, (frame.height * scale) / view.height, 0, 0];
}

interface Upload {
  make(device: GPUDevice): GPUTexture;
  drop(): void;
}

function pixelUpload(data: Uint8Array, width: number, height: number): Upload {
  return {
    make(device) {
      const texture = device.createTexture({
        size: [width, height],
        format: "rgba8unorm",
        usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
      });
      device.queue.writeTexture(
        { texture },
        data as Uint8Array<ArrayBuffer>,
        { bytesPerRow: width * 4 },
        [width, height],
      );
      return texture;
    },
    drop() {},
  };
}

export function uploadOf(frame: unknown): Upload {
  if (isNativeBuffer(frame)) {
    if (isMemoryFrame(frame)) {
      const { data, width, height } = memoryPixels(frame);
      return pixelUpload(data, width, height);
    }
    const held = HeldHandle.retain(frame.handle);
    return { make: (device) => importHandle(device, held.value), drop: () => held.release() };
  }
  if (frame instanceof ImageBitmap) {
    const { width, height } = frame;
    return {
      make(device) {
        const texture = device.createTexture({
          size: [width, height],
          format: "rgba8unorm",
          usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST | GPUTextureUsage.RENDER_ATTACHMENT,
        });
        device.queue.copyExternalImageToTexture({ source: frame }, { texture }, [width, height]);
        return texture;
      },
      drop() {},
    };
  }
  return unsupported("NativeBufferView.present of this source (a NativeBuffer or an ImageBitmap)");
}

let shared: Promise<GPUDevice> | null = null;

function viewDevice(): Promise<GPUDevice> {
  shared ??= (async () => {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) throw new Error("NativeBufferView: no GPU adapter");
    const device = (await adapter.requestDevice()) as unknown as GPUDevice;
    void device.lost.then(() => {
      shared = null;
    });
    return device;
  })().catch((error) => {
    shared = null;
    throw error;
  });
  return shared;
}

let nextViewId = 1;

export function NativeBufferCanvas(props: NativeBufferViewProps): JSX.Element {
  const viewId = nextViewId++;
  const [own, rest] = split(props, ["ref", "resizeMode", "onPixelSizeChange", "onLayout", "android", "children"]);
  let canvas: CanvasRef | null = null;
  let context: RNCanvasContext | null = null;
  let device: GPUDevice | null = null;
  let pipeline: GPURenderPipeline | null = null;
  let pending: Upload | null = null;
  let latest: GPUTexture | null = null;
  let frame: number | null = null;
  let gone = false;
  let mode: NativeBufferResizeMode = "stretch";

  const draw = () => {
    frame = null;
    if (gone || !device) return;
    if (pending) {
      const upload = pending;
      pending = null;
      try {
        latest = upload.make(device);
      } finally {
        upload.drop();
      }
    }
    if (!canvas || !latest) return;
    const format = navigator.gpu.getPreferredCanvasFormat();
    if (!context) {
      context = canvas.getContext("webgpu");
      if (!context) return;
      context.configure({ device: device as unknown as globalThis.GPUDevice, format, alphaMode: "premultiplied" });
    }
    const surface = canvas.getNativeSurface();
    const target = context.canvas as HTMLCanvasElement;
    target.width = Math.max(1, Math.round(surface.clientWidth * pixelRatio()));
    target.height = Math.max(1, Math.round(surface.clientHeight * pixelRatio()));
    const gpu = device as unknown as globalThis.GPUDevice;
    if (!pipeline) {
      const module = gpu.createShaderModule({ code: SHADER });
      pipeline = gpu.createRenderPipeline({
        layout: "auto",
        vertex: { module },
        fragment: { module, targets: [{ format }] },
        primitive: { topology: "triangle-strip" },
      });
    }
    const uniform = gpu.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    gpu.queue.writeBuffer(uniform, 0, new Float32Array(placement(mode, latest, target)));
    const group = gpu.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: uniform } },
        { binding: 1, resource: (latest as unknown as globalThis.GPUTexture).createView() },
        { binding: 2, resource: gpu.createSampler({ magFilter: "linear", minFilter: "linear" }) },
      ],
    });
    const encoder = gpu.createCommandEncoder();
    const pass = encoder.beginRenderPass({
      colorAttachments: [{ view: context.getCurrentTexture().createView(), loadOp: "clear", storeOp: "store" }],
    });
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, group);
    pass.draw(4);
    pass.end();
    gpu.queue.submit([encoder.finish()]);
    context.present();
  };

  const schedule = () => {
    if (gone || frame !== null || typeof globalThis.requestAnimationFrame !== "function") return;
    frame = globalThis.requestAnimationFrame(() => {
      try {
        draw();
      } catch (error) {
        console.error(error);
      }
    });
  };

  const view: NativeBufferViewRef = {
    viewId,
    present(source, done) {
      if (done && done.fences.length > 0) return unsupported("NativeBufferView.present with shared fences");
      if (gone) return;
      const next = uploadOf(source);
      pending?.drop();
      pending = next;
      schedule();
    },
  };

  void viewDevice()
    .then((made) => {
      device = made;
      schedule();
    })
    .catch((error) => console.error(error));

  effect(() => {
    mode = own.resizeMode ?? "stretch";
    schedule();
  });

  cleanup(() => {
    gone = true;
    pending?.drop();
    pending = null;
    latest = null;
    if (frame !== null) globalThis.cancelAnimationFrame(frame);
  });

  own.ref?.(view);

  return (
    <Canvas
      {...rest}
      transparent
      ref={(made: CanvasRef | null) => {
        canvas = made;
        context = null;
        schedule();
      }}
      onLayout={(event) => {
        own.onLayout?.(event);
        const { width, height } = event.bounds.size;
        const size = { width: Math.round(width * pixelRatio()), height: Math.round(height * pixelRatio()) };
        if (size.width > 0 && size.height > 0) own.onPixelSizeChange?.(size);
        schedule();
      }}
    />
  );
}
