import { View } from "nsh";
import { StyleSheet } from "../../components/StyleSheet";
import { Canvas } from "nsh-webgpu";
import { mat3, mat4 } from "../../lib/wgpu-matrix";

import { useWebGPU } from "../../harness/useWebGPU";

import { solidColorLitWGSL, wireframeWGSL } from "./Shaders";
import { modelData } from "./models";
import { randColor, randElement } from "./utils";

type TypedArrayView = Float32Array | Uint32Array;

function createBufferWithData(
  device: GPUDevice,
  data: TypedArrayView,
  usage: GPUBufferUsageFlags,
) {
  const buffer = device.createBuffer({
    size: data.byteLength,
    usage,
  });
  device.queue.writeBuffer(buffer, 0, data);
  return buffer;
}

type Model = {
  vertexBuffer: GPUBuffer;
  indexBuffer: GPUBuffer;
  indexFormat: GPUIndexFormat;
  vertexCount: number;
};

const settings = {
  barycentricCoordinatesBased: false,
  thickness: 2,
  alphaThreshold: 0.5,
  animate: true,
  lines: true,
  depthBias: 1,
  depthBiasSlopeScale: 0.5,
  models: true,
};

function createVertexAndIndexBuffer(
  device: GPUDevice,
  { vertices, indices }: { vertices: Float32Array; indices: Uint32Array },
): Model {
  const vertexBuffer = createBufferWithData(
    device,
    vertices,
    GPUBufferUsage.VERTEX | GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
  );
  const indexBuffer = createBufferWithData(
    device,
    indices,
    GPUBufferUsage.INDEX | GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
  );
  return {
    vertexBuffer,
    indexBuffer,
    indexFormat: "uint32",
    vertexCount: indices.length,
  };
}

export const Wireframe = () => {
  const ref = useWebGPU(({ context, device, presentationFormat, canvas }) => {
    context.configure({
      device,
      format: presentationFormat,
      alphaMode: "premultiplied",
    });
    const depthFormat = "depth24plus";

    const models = Object.values(modelData).map((data) =>
      createVertexAndIndexBuffer(device, data),
    );

    const litModule = device.createShaderModule({
      code: solidColorLitWGSL,
    });

    const wireframeModule = device.createShaderModule({
      code: wireframeWGSL,
    });

    const litBindGroupLayout = device.createBindGroupLayout({
      label: "lit bind group layout",
      entries: [
        {
          binding: 0,
          visibility: GPUShaderStage.VERTEX | GPUShaderStage.FRAGMENT,
          buffer: {},
        },
      ],
    });

    const litPipeline = device.createRenderPipeline({
      label: "lit pipeline",
      layout: device.createPipelineLayout({
        bindGroupLayouts: [litBindGroupLayout],
      }),
      vertex: {
        module: litModule,
        buffers: [
          {
            arrayStride: 6 * 4,
            attributes: [
              {
                shaderLocation: 0,
                offset: 0,
                format: "float32x3",
              },
              {
                shaderLocation: 1,
                offset: 3 * 4,
                format: "float32x3",
              },
            ],
          },
        ],
      },
      fragment: {
        module: litModule,
        targets: [{ format: presentationFormat }],
      },
      primitive: {
        cullMode: "back",
      },
      depthStencil: {
        depthWriteEnabled: true,
        depthCompare: "less",
        depthBias: settings.depthBias,
        depthBiasSlopeScale: settings.depthBiasSlopeScale,
        format: depthFormat,
      },
    });

    const wireframePipeline = device.createRenderPipeline({
      label: "wireframe pipeline",
      layout: "auto",
      vertex: {
        module: wireframeModule,
        entryPoint: "vsIndexedU32",
      },
      fragment: {
        module: wireframeModule,
        entryPoint: "fs",
        targets: [{ format: presentationFormat }],
      },
      primitive: {
        topology: "line-list",
      },
      depthStencil: {
        depthWriteEnabled: true,
        depthCompare: "less-equal",
        format: depthFormat,
      },
    });

    const barycentricCoordinatesBasedWireframePipeline =
      device.createRenderPipeline({
        label: "barycentric coordinates based wireframe pipeline",
        layout: "auto",
        vertex: {
          module: wireframeModule,
          entryPoint: "vsIndexedU32BarycentricCoordinateBasedLines",
        },
        fragment: {
          module: wireframeModule,
          entryPoint: "fsBarycentricCoordinateBasedLines",
          targets: [
            {
              format: presentationFormat,
              blend: {
                color: {
                  srcFactor: "one",
                  dstFactor: "one-minus-src-alpha",
                },
                alpha: {
                  srcFactor: "one",
                  dstFactor: "one-minus-src-alpha",
                },
              },
            },
          ],
        },
        primitive: {
          topology: "triangle-list",
        },
        depthStencil: {
          depthWriteEnabled: true,
          depthCompare: "less-equal",
          format: depthFormat,
        },
      });

    type ObjectInfo = {
      worldViewProjectionMatrixValue: Float32Array;
      worldMatrixValue: Float32Array;
      uniformValues: Float32Array;
      uniformBuffer: GPUBuffer;
      lineUniformValues: Float32Array;
      lineUniformBuffer: GPUBuffer;
      litBindGroup: GPUBindGroup;
      wireframeBindGroups: GPUBindGroup[];
      model: Model;
    };

    const objectInfos: ObjectInfo[] = [];

    const numObjects = 200;
    for (let i = 0; i < numObjects; ++i) {
      const uniformValues = new Float32Array(16 + 16 + 4);
      const uniformBuffer = device.createBuffer({
        size: uniformValues.byteLength,
        usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
      });
      const kWorldViewProjectionMatrixOffset = 0;
      const kWorldMatrixOffset = 16;
      const kColorOffset = 32;
      const worldViewProjectionMatrixValue = uniformValues.subarray(
        kWorldViewProjectionMatrixOffset,
        kWorldViewProjectionMatrixOffset + 16,
      );
      const worldMatrixValue = uniformValues.subarray(
        kWorldMatrixOffset,
        kWorldMatrixOffset + 15,
      );
      const colorValue = uniformValues.subarray(kColorOffset, kColorOffset + 4);
      colorValue.set(randColor());

      const model = randElement(models);

      const litBindGroup = device.createBindGroup({
        layout: litBindGroupLayout,
        entries: [{ binding: 0, resource: { buffer: uniformBuffer } }],
      });

      const lineUniformValues = new Float32Array(3 + 1);
      const lineUniformValuesAsU32 = new Uint32Array(lineUniformValues.buffer);
      const lineUniformBuffer = device.createBuffer({
        size: lineUniformValues.byteLength,
        usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
      });
      lineUniformValuesAsU32[0] = 6;

      const wireframeBindGroup = device.createBindGroup({
        layout: wireframePipeline.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: { buffer: uniformBuffer } },
          { binding: 1, resource: { buffer: model.vertexBuffer } },
          { binding: 2, resource: { buffer: model.indexBuffer } },
          { binding: 3, resource: { buffer: lineUniformBuffer } },
        ],
      });

      const barycentricCoordinatesBasedWireframeBindGroup =
        device.createBindGroup({
          layout:
            barycentricCoordinatesBasedWireframePipeline.getBindGroupLayout(0),
          entries: [
            { binding: 0, resource: { buffer: uniformBuffer } },
            { binding: 1, resource: { buffer: model.vertexBuffer } },
            { binding: 2, resource: { buffer: model.indexBuffer } },
            { binding: 3, resource: { buffer: lineUniformBuffer } },
          ],
        });

      objectInfos.push({
        worldViewProjectionMatrixValue,
        worldMatrixValue,
        uniformValues,
        uniformBuffer,
        lineUniformValues,
        lineUniformBuffer,
        litBindGroup,
        wireframeBindGroups: [
          wireframeBindGroup,
          barycentricCoordinatesBasedWireframeBindGroup,
        ],
        model,
      });
    }

    const renderPassDescriptor: GPURenderPassDescriptor = {
      label: "our basic canvas renderPass",
      // @ts-expect-error
      colorAttachments: [
        {
          view: undefined,
          clearValue: [0.3, 0.3, 0.3, 1],
          loadOp: "clear",
          storeOp: "store",
        },
      ],
      depthStencilAttachment: {
        // @ts-expect-error
        view: undefined,
        depthClearValue: 1.0,
        depthLoadOp: "clear",
        depthStoreOp: "store",
      },
    };

    objectInfos.forEach(({ lineUniformBuffer, lineUniformValues }) => {
      lineUniformValues[1] = settings.thickness;
      lineUniformValues[2] = settings.alphaThreshold;
      device.queue.writeBuffer(lineUniformBuffer, 0, lineUniformValues);
    });

    let depthTexture: GPUTexture | undefined;

    let time = 0.0;
    function render(ts: number) {
      if (settings.animate) {
        time = ts * 0.001;
      }

      const canvasTexture = context.getCurrentTexture();
      // @ts-expect-error
      renderPassDescriptor.colorAttachments[0].view =
        canvasTexture.createView();

      if (
        !depthTexture ||
        depthTexture.width !== canvasTexture.width ||
        depthTexture.height !== canvasTexture.height
      ) {
        if (depthTexture) {
          depthTexture.destroy();
        }
        depthTexture = device.createTexture({
          size: [canvasTexture.width, canvasTexture.height],
          format: "depth24plus",
          usage: GPUTextureUsage.RENDER_ATTACHMENT,
        });
      }
      // @ts-expect-error
      renderPassDescriptor.depthStencilAttachment.view =
        depthTexture.createView();

      const fov = (60 * Math.PI) / 180;
      const aspect = canvas.width / canvas.height;
      const projection = mat4.perspective(fov, aspect, 0.1, 1000);

      const view = mat4.lookAt(
        [-300, 0, 300],
        [0, 0, 0],
        [0, 1, 0],
      );

      const viewProjection = mat4.multiply(projection, view);

      const encoder = device.createCommandEncoder();

      const pass = encoder.beginRenderPass(renderPassDescriptor);
      pass.setPipeline(litPipeline);

      objectInfos.forEach(
        (
          {
            uniformBuffer,
            uniformValues,
            worldViewProjectionMatrixValue,
            worldMatrixValue,
            litBindGroup,
            model: { vertexBuffer, indexBuffer, indexFormat, vertexCount },
          },
          i,
        ) => {
          const world = mat4.identity();
          mat4.translate(
            world,
            [0, 0, Math.sin(i * 3.721 + time * 0.1) * 200],
            world,
          );
          mat4.rotateX(world, i * 4.567, world);
          mat4.rotateY(world, i * 2.967, world);
          mat4.translate(
            world,
            [0, 0, Math.sin(i * 9.721 + time * 0.1) * 200],
            world,
          );
          mat4.rotateX(world, time * 0.53 + i, world);

          mat4.multiply(viewProjection, world, worldViewProjectionMatrixValue);
          mat3.fromMat4(world, worldMatrixValue);

          device.queue.writeBuffer(uniformBuffer, 0, uniformValues);

          if (settings.models) {
            pass.setVertexBuffer(0, vertexBuffer);
            pass.setIndexBuffer(indexBuffer, indexFormat);
            pass.setBindGroup(0, litBindGroup);
            pass.drawIndexed(vertexCount);
          }
        },
      );

      if (settings.lines) {
        const [bindGroupNdx, countMult, pipeline] =
          settings.barycentricCoordinatesBased
            ? [1, 1, barycentricCoordinatesBasedWireframePipeline]
            : [0, 2, wireframePipeline];
        pass.setPipeline(pipeline);
        objectInfos.forEach(
          ({ wireframeBindGroups, model: { vertexCount } }) => {
            pass.setBindGroup(0, wireframeBindGroups[bindGroupNdx]);
            pass.draw(vertexCount * countMult);
          },
        );
      }

      pass.end();

      const commandBuffer = encoder.finish();
      device.queue.submit([commandBuffer]);
    }
    return render;
  });

  return (
    <View style={style.container}>
      <Canvas ref={ref} style={style.webgpu} />
    </View>
  );
};

const style = StyleSheet.create({
  container: {
    flex: 1,
  },
  webgpu: {
    flex: 1,
  },
});
