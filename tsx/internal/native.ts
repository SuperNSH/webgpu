export {
  Wgpu,
  WgpuAdapter,
  WgpuBindGroup,
  WgpuBindGroupLayout,
  WgpuBuffer,
  WgpuCanvasContext,
  WgpuCommandEncoder,
  WgpuComputePassEncoder,
  WgpuComputePipeline,
  WgpuDevice,
  WgpuExternalTexture,
  WgpuImageBitmap,
  WgpuNativeBuffer,
  WgpuOffscreenCanvas,
  WgpuPipelineLayout,
  WgpuQuerySet,
  WgpuQueue,
  WgpuRenderBundle,
  WgpuRenderBundleEncoder,
  WgpuRenderPassEncoder,
  WgpuRenderPipeline,
  WgpuSampler,
  WgpuShaderModule,
  WgpuTexture,
  WgpuTextureView,
} from "nsh-webgpu/native";

const NATIVE_ERROR =
  /^(TypeError|RangeError|OperationError|AbortError|InvalidStateError|ERR_WEBGPU_UNSUPPORTED): ([\s\S]*)$/;

export function unsupportedError(message: string): Error {
  const error = new Error(`ERR_WEBGPU_UNSUPPORTED: ${message}`) as Error & { code: string };
  error.code = "ERR_WEBGPU_UNSUPPORTED";
  return error;
}

export function unsupported(what: string): never {
  throw unsupportedError(`${what} is not supported by nsh-webgpu (see docs/parity.md)`);
}

export function translate(error: unknown): unknown {
  const match = error instanceof Error ? NATIVE_ERROR.exec(error.message) : null;
  if (!match) return error;
  const [, name, message] = match;
  switch (name) {
    case "TypeError":
      return new TypeError(message);
    case "RangeError":
      return new RangeError(message);
    case "ERR_WEBGPU_UNSUPPORTED":
      return unsupportedError(message);
    default:
      return new DOMException(message, name);
  }
}

export function call<T>(f: () => T): T {
  try {
    return f();
  } catch (error) {
    throw translate(error);
  }
}

export async function callAsync<T>(f: () => Promise<T>): Promise<T> {
  try {
    return await f();
  } catch (error) {
    throw translate(error);
  }
}
