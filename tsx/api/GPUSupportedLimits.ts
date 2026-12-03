import { internal } from "../internal/object";

export class GPUSupportedLimits {
  get __brand(): "GPUSupportedLimits" {
    return "GPUSupportedLimits";
  }
  readonly #limits: Readonly<Record<string, number>>;

  constructor(token: unknown, limits: Record<string, number>) {
    internal(token);
    this.#limits = { ...limits };
  }

  #get(name: string): number {
    return this.#limits[name] ?? 0;
  }

  get maxTextureDimension1D(): number {
    return this.#get("maxTextureDimension1D");
  }

  get maxTextureDimension2D(): number {
    return this.#get("maxTextureDimension2D");
  }

  get maxTextureDimension3D(): number {
    return this.#get("maxTextureDimension3D");
  }

  get maxTextureArrayLayers(): number {
    return this.#get("maxTextureArrayLayers");
  }

  get maxBindGroups(): number {
    return this.#get("maxBindGroups");
  }

  get maxBindGroupsPlusVertexBuffers(): number {
    return this.#get("maxBindGroupsPlusVertexBuffers");
  }

  get maxBindingsPerBindGroup(): number {
    return this.#get("maxBindingsPerBindGroup");
  }

  get maxDynamicUniformBuffersPerPipelineLayout(): number {
    return this.#get("maxDynamicUniformBuffersPerPipelineLayout");
  }

  get maxDynamicStorageBuffersPerPipelineLayout(): number {
    return this.#get("maxDynamicStorageBuffersPerPipelineLayout");
  }

  get maxSampledTexturesPerShaderStage(): number {
    return this.#get("maxSampledTexturesPerShaderStage");
  }

  get maxSamplersPerShaderStage(): number {
    return this.#get("maxSamplersPerShaderStage");
  }

  get maxStorageBuffersPerShaderStage(): number {
    return this.#get("maxStorageBuffersPerShaderStage");
  }

  get maxStorageTexturesPerShaderStage(): number {
    return this.#get("maxStorageTexturesPerShaderStage");
  }

  get maxUniformBuffersPerShaderStage(): number {
    return this.#get("maxUniformBuffersPerShaderStage");
  }

  get maxUniformBufferBindingSize(): number {
    return this.#get("maxUniformBufferBindingSize");
  }

  get maxStorageBufferBindingSize(): number {
    return this.#get("maxStorageBufferBindingSize");
  }

  get minUniformBufferOffsetAlignment(): number {
    return this.#get("minUniformBufferOffsetAlignment");
  }

  get minStorageBufferOffsetAlignment(): number {
    return this.#get("minStorageBufferOffsetAlignment");
  }

  get maxVertexBuffers(): number {
    return this.#get("maxVertexBuffers");
  }

  get maxBufferSize(): number {
    return this.#get("maxBufferSize");
  }

  get maxVertexAttributes(): number {
    return this.#get("maxVertexAttributes");
  }

  get maxVertexBufferArrayStride(): number {
    return this.#get("maxVertexBufferArrayStride");
  }

  get maxInterStageShaderVariables(): number {
    return this.#get("maxInterStageShaderVariables");
  }

  get maxColorAttachments(): number {
    return this.#get("maxColorAttachments");
  }

  get maxColorAttachmentBytesPerSample(): number {
    return this.#get("maxColorAttachmentBytesPerSample");
  }

  get maxComputeWorkgroupStorageSize(): number {
    return this.#get("maxComputeWorkgroupStorageSize");
  }

  get maxComputeInvocationsPerWorkgroup(): number {
    return this.#get("maxComputeInvocationsPerWorkgroup");
  }

  get maxComputeWorkgroupSizeX(): number {
    return this.#get("maxComputeWorkgroupSizeX");
  }

  get maxComputeWorkgroupSizeY(): number {
    return this.#get("maxComputeWorkgroupSizeY");
  }

  get maxComputeWorkgroupSizeZ(): number {
    return this.#get("maxComputeWorkgroupSizeZ");
  }

  get maxComputeWorkgroupsPerDimension(): number {
    return this.#get("maxComputeWorkgroupsPerDimension");
  }

  get maxImmediateSize(): number {
    return this.#get("maxImmediateSize");
  }

  get maxStorageBuffersInVertexStage(): number {
    return this.#get("maxStorageBuffersInVertexStage");
  }

  get maxStorageBuffersInFragmentStage(): number {
    return this.#get("maxStorageBuffersInFragmentStage");
  }

  get maxStorageTexturesInVertexStage(): number {
    return this.#get("maxStorageTexturesInVertexStage");
  }

  get maxStorageTexturesInFragmentStage(): number {
    return this.#get("maxStorageTexturesInFragmentStage");
  }

  toJSON(): Record<string, number> {
    const out: Record<string, number> = {};
    for (const name of Object.getOwnPropertyNames(GPUSupportedLimits.prototype)) {
      if (name.startsWith("max") || name.startsWith("min")) {
        out[name] = (this as unknown as Record<string, number>)[name];
      }
    }
    return out;
  }

  get [Symbol.toStringTag](): string {
    return "GPUSupportedLimits";
  }
}
