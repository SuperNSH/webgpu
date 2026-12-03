/* eslint-disable camelcase */
import { View } from "nsh";
import { StyleSheet } from "../../components/StyleSheet";
import { Canvas } from "nsh-webgpu";
import { mat4, vec3 } from "../../lib/wgpu-matrix";

import { useWebGPU } from "../../harness/useWebGPU";
import { assets, fetchAsset } from "../../components/useAssets";

import { particleWGSL, probabilityMapWGSL } from "./Shaders";

const numParticles = 50000;
const particlePositionOffset = 0;
const particleColorOffset = 4 * 4;
const particleInstanceByteSize =
  3 * 4 +
  1 * 4 +
  4 * 4 +
  3 * 4 +
  1 * 4 +
  0;

export function Particules() {
  const ref = useWebGPU(async ({ context, device, canvas }) => {
    const presentationFormat = "rgba16float";

    function configureContext() {
      context.configure({
        device,
        format: presentationFormat,
        alphaMode: "premultiplied",
      });
    }

    const particlesBuffer = device.createBuffer({
      size: numParticles * particleInstanceByteSize,
      usage: GPUBufferUsage.VERTEX | GPUBufferUsage.STORAGE,
    });

    const renderPipeline = device.createRenderPipeline({
      layout: "auto",
      vertex: {
        module: device.createShaderModule({
          code: particleWGSL,
        }),
        buffers: [
          {
            arrayStride: particleInstanceByteSize,
            stepMode: "instance",
            attributes: [
              {
                shaderLocation: 0,
                offset: particlePositionOffset,
                format: "float32x3",
              },
              {
                shaderLocation: 1,
                offset: particleColorOffset,
                format: "float32x4",
              },
            ],
          },
          {
            arrayStride: 2 * 4,
            stepMode: "vertex",
            attributes: [
              {
                shaderLocation: 2,
                offset: 0,
                format: "float32x2",
              },
            ],
          },
        ],
      },
      fragment: {
        module: device.createShaderModule({
          code: particleWGSL,
        }),
        targets: [
          {
            format: presentationFormat,
            blend: {
              color: {
                srcFactor: "src-alpha",
                dstFactor: "one",
                operation: "add",
              },
              alpha: {
                srcFactor: "zero",
                dstFactor: "one",
                operation: "add",
              },
            },
          },
        ],
      },
      primitive: {
        topology: "triangle-list",
      },

      depthStencil: {
        depthWriteEnabled: false,
        depthCompare: "less",
        format: "depth24plus",
      },
    });

    const depthTexture = device.createTexture({
      size: [canvas.width, canvas.height],
      format: "depth24plus",
      usage: GPUTextureUsage.RENDER_ATTACHMENT,
    });

    const uniformBufferSize =
      4 * 4 * 4 +
      3 * 4 +
      4 +
      3 * 4 +
      4 +
      0;
    const uniformBuffer = device.createBuffer({
      size: uniformBufferSize,
      usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
    });

    const uniformBindGroup = device.createBindGroup({
      layout: renderPipeline.getBindGroupLayout(0),
      entries: [
        {
          binding: 0,
          resource: {
            buffer: uniformBuffer,
          },
        },
      ],
    });

    const renderPassDescriptor: GPURenderPassDescriptor = {
      // eslint-disable-next-line @typescript-eslint/ban-ts-comment
      // @ts-expect-error
      colorAttachments: [
        {
          view: undefined,
          clearValue: [0, 0, 0, 1],
          loadOp: "clear",
          storeOp: "store",
        },
      ],
      depthStencilAttachment: {
        view: depthTexture.createView(),

        depthClearValue: 1.0,
        depthLoadOp: "clear",
        depthStoreOp: "store",
      },
    };

    const quadVertexBuffer = device.createBuffer({
      size: 6 * 2 * 4,
      usage: GPUBufferUsage.VERTEX,
      mappedAtCreation: true,
    });
    // prettier-ignore
    const vertexData = [
  -1.0, -1.0, +1.0, -1.0, -1.0, +1.0, -1.0, +1.0, +1.0, -1.0, +1.0, +1.0,
];
    new Float32Array(quadVertexBuffer.getMappedRange()).set(vertexData);
    quadVertexBuffer.unmap();

    let textureWidth = 1;
    let textureHeight = 1;
    let numMipLevels = 1;
    let texture: GPUTexture;
    {
      const response = await fetchAsset(assets.react);
      const imageBitmap = await createImageBitmap(await response.blob());

      while (
        textureWidth < imageBitmap.width ||
        textureHeight < imageBitmap.height
      ) {
        textureWidth *= 2;
        textureHeight *= 2;
        numMipLevels++;
      }
      texture = device.createTexture({
        size: [imageBitmap.width, imageBitmap.height, 1],
        mipLevelCount: numMipLevels,
        format: "rgba8unorm",
        usage:
          GPUTextureUsage.TEXTURE_BINDING |
          GPUTextureUsage.STORAGE_BINDING |
          GPUTextureUsage.COPY_DST |
          GPUTextureUsage.RENDER_ATTACHMENT,
      });
      device.queue.copyExternalImageToTexture(
        { source: imageBitmap },
        { texture: texture },
        [imageBitmap.width, imageBitmap.height],
      );
    }

    {
      const probabilityMapImportLevelPipeline = device.createComputePipeline({
        layout: "auto",
        compute: {
          module: device.createShaderModule({ code: probabilityMapWGSL }),
          entryPoint: "import_level",
        },
      });
      const probabilityMapExportLevelPipeline = device.createComputePipeline({
        layout: "auto",
        compute: {
          module: device.createShaderModule({ code: probabilityMapWGSL }),
          entryPoint: "export_level",
        },
      });

      const probabilityMapUBOBufferSize =
        1 * 4 +
        3 * 4 +
        0;
      const probabilityMapUBOBuffer = device.createBuffer({
        size: probabilityMapUBOBufferSize,
        usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
      });
      const buffer_a = device.createBuffer({
        size: textureWidth * textureHeight * 4,
        usage: GPUBufferUsage.STORAGE,
      });
      const buffer_b = device.createBuffer({
        size: textureWidth * textureHeight * 4,
        usage: GPUBufferUsage.STORAGE,
      });
      device.queue.writeBuffer(
        probabilityMapUBOBuffer,
        0,
        new Int32Array([textureWidth]),
      );
      const commandEncoder = device.createCommandEncoder();
      for (let level = 0; level < numMipLevels; level++) {
        const levelWidth = textureWidth >> level;
        const levelHeight = textureHeight >> level;
        const pipeline =
          level === 0
            ? probabilityMapImportLevelPipeline.getBindGroupLayout(0)
            : probabilityMapExportLevelPipeline.getBindGroupLayout(0);
        const probabilityMapBindGroup = device.createBindGroup({
          layout: pipeline,
          entries: [
            {
              binding: 0,
              resource: { buffer: probabilityMapUBOBuffer },
            },
            {
              binding: 1,
              resource: { buffer: level & 1 ? buffer_a : buffer_b },
            },
            {
              binding: 2,
              resource: { buffer: level & 1 ? buffer_b : buffer_a },
            },
            {
              binding: 3,
              resource: texture.createView({
                format: "rgba8unorm",
                dimension: "2d",
                baseMipLevel: level,
                mipLevelCount: 1,
              }),
            },
          ],
        });
        if (level === 0) {
          const passEncoder = commandEncoder.beginComputePass();
          passEncoder.setPipeline(probabilityMapImportLevelPipeline);
          passEncoder.setBindGroup(0, probabilityMapBindGroup);
          passEncoder.dispatchWorkgroups(
            Math.ceil(levelWidth / 64),
            levelHeight,
          );
          passEncoder.end();
        } else {
          const passEncoder = commandEncoder.beginComputePass();
          passEncoder.setPipeline(probabilityMapExportLevelPipeline);
          passEncoder.setBindGroup(0, probabilityMapBindGroup);
          passEncoder.dispatchWorkgroups(
            Math.ceil(levelWidth / 64),
            levelHeight,
          );
          passEncoder.end();
        }
      }
      device.queue.submit([commandEncoder.finish()]);
    }

    const simulationParams = {
      simulate: true,
      deltaTime: 0.04,
      toneMappingMode: "standard",
      brightnessFactor: 1.0,
    };

    const simulationUBOBufferSize =
      1 * 4 +
      1 * 4 +
      3 * 4 +
      4 * 4 +
      0;
    const simulationUBOBuffer = device.createBuffer({
      size: simulationUBOBufferSize,
      usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
    });

    const computePipeline = device.createComputePipeline({
      layout: "auto",
      compute: {
        module: device.createShaderModule({
          code: particleWGSL,
        }),
        entryPoint: "simulate",
      },
    });
    const computeBindGroup = device.createBindGroup({
      layout: computePipeline.getBindGroupLayout(0),
      entries: [
        {
          binding: 0,
          resource: {
            buffer: simulationUBOBuffer,
          },
        },
        {
          binding: 1,
          resource: {
            buffer: particlesBuffer,
            offset: 0,
            size: numParticles * particleInstanceByteSize,
          },
        },
        {
          binding: 2,
          resource: texture.createView(),
        },
      ],
    });

    const aspect = canvas.width / canvas.height;
    const projection = mat4.perspective((2 * Math.PI) / 5, aspect, 1, 100.0);
    const view = mat4.create();
    const mvp = mat4.create();

    function frame() {
      device.queue.writeBuffer(
        simulationUBOBuffer,
        0,
        new Float32Array([
          simulationParams.simulate ? simulationParams.deltaTime : 0.0,
          simulationParams.brightnessFactor,
          0.0,
          0.0,
          0.0,
          Math.random() * 100,
          Math.random() * 100,
          1 + Math.random(),
          1 + Math.random(),
        ]),
      );

      mat4.identity(view);
      mat4.translate(view, vec3.fromValues(0, 0, -3), view);
      mat4.rotateX(view, 0, view);
      mat4.multiply(projection, view, mvp);

      // prettier-ignore
      device.queue.writeBuffer(
    uniformBuffer,
    0,
    new Float32Array([
      mvp[0], mvp[1], mvp[2], mvp[3],
      mvp[4], mvp[5], mvp[6], mvp[7],
      mvp[8], mvp[9], mvp[10], mvp[11],
      mvp[12], mvp[13], mvp[14], mvp[15],

      view[0], view[4], view[8],

      0,

      view[1], view[5], view[9],

      0,
    ])
  );
      const swapChainTexture = context.getCurrentTexture();
      // eslint-disable-next-line @typescript-eslint/ban-ts-comment
      // @ts-expect-error
      renderPassDescriptor.colorAttachments[0].view =
        swapChainTexture.createView();

      const commandEncoder = device.createCommandEncoder();
      {
        const passEncoder = commandEncoder.beginComputePass();
        passEncoder.setPipeline(computePipeline);
        passEncoder.setBindGroup(0, computeBindGroup);
        passEncoder.dispatchWorkgroups(Math.ceil(numParticles / 64));
        passEncoder.end();
      }
      {
        const passEncoder =
          commandEncoder.beginRenderPass(renderPassDescriptor);
        passEncoder.setPipeline(renderPipeline);
        passEncoder.setBindGroup(0, uniformBindGroup);
        passEncoder.setVertexBuffer(0, particlesBuffer);
        passEncoder.setVertexBuffer(1, quadVertexBuffer);
        passEncoder.draw(6, numParticles, 0, 0);
        passEncoder.end();
      }

      device.queue.submit([commandEncoder.finish()]);
    }
    configureContext();
    return frame;
  });

  return (
    <View style={style.container}>
      <Canvas ref={ref} style={style.webgpu} />
    </View>
  );
}

const style = StyleSheet.create({
  container: {
    flex: 1,
  },
  webgpu: {
    flex: 1,
  },
});
