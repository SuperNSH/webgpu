import { View } from "nsh";
import { Canvas } from "nsh-webgpu";
import { mat4 } from "../../lib/wgpu-matrix";

import { useWebGPU } from "../../harness/useWebGPU";
import { GUI } from "../../components/GUI";

import { showTextureWGSL, texturedSquareWGSL } from "./Shaders";

const kMatrices: Readonly<Float32Array> = new Float32Array([
  ...mat4.scale(mat4.rotationZ(Math.PI / 16), [2, 2, 1]),
  ...mat4.scale(mat4.identity(), [2, 2, 1]),
  ...mat4.scale(mat4.rotationX(-Math.PI * 0.3), [2, 2, 1]),
  ...mat4.scale(mat4.rotationX(-Math.PI * 0.42), [2, 2, 1]),
  ...mat4.rotationZ(Math.PI / 16),
  ...mat4.identity(),
  ...mat4.rotationX(-Math.PI * 0.3),
  ...mat4.rotationX(-Math.PI * 0.42),
  ...mat4.scale(mat4.rotationZ(Math.PI / 16), [0.9, 0.9, 1]),
  ...mat4.scale(mat4.identity(), [0.9, 0.9, 1]),
  ...mat4.scale(mat4.rotationX(-Math.PI * 0.3), [0.9, 0.9, 1]),
  ...mat4.scale(mat4.rotationX(-Math.PI * 0.42), [0.9, 0.9, 1]),
  ...mat4.scale(mat4.rotationZ(Math.PI / 16), [0.3, 0.3, 1]),
  ...mat4.scale(mat4.identity(), [0.3, 0.3, 1]),
  ...mat4.scale(mat4.rotationX(-Math.PI * 0.3), [0.3, 0.3, 1]),
]);

export const SamplerParameters = () => {
  const ref = useWebGPU(({ context, device, presentationFormat, canvas }) => {

    const kInitConfig = {
      flangeLogSize: 1.0,
      highlightFlange: false,
      animation: 0.1,
    } as const;
    const config = { ...kInitConfig };
    const updateConfigBuffer = () => {
      const t = (performance.now() / 1000) * 0.5;
      const data = new Float32Array([
        Math.cos(t) * config.animation,
        Math.sin(t) * config.animation,
        (2 ** config.flangeLogSize - 1) / 2,
        Number(config.highlightFlange),
      ]);
      device.queue.writeBuffer(bufConfig, 64, data);
    };

    const kInitSamplerDescriptor = {
      addressModeU: "clamp-to-edge",
      addressModeV: "clamp-to-edge",
      magFilter: "linear",
      minFilter: "linear",
      mipmapFilter: "linear",
      lodMinClamp: 0,
      lodMaxClamp: 4,
      maxAnisotropy: 1,
    } as const;
    const samplerDescriptor: GPUSamplerDescriptor = {
      ...kInitSamplerDescriptor,
    };

    const gui = new GUI();
    {
      const buttons = {
        initial() {
          Object.assign(config, kInitConfig);
          Object.assign(samplerDescriptor, kInitSamplerDescriptor);
          gui.updateDisplay();
        },
        checkerboard() {
          Object.assign(config, { flangeLogSize: 10 });
          Object.assign(samplerDescriptor, {
            addressModeU: "repeat",
            addressModeV: "repeat",
          });
          gui.updateDisplay();
        },
        smooth() {
          Object.assign(samplerDescriptor, {
            magFilter: "linear",
            minFilter: "linear",
            mipmapFilter: "linear",
          });
          gui.updateDisplay();
        },
        crunchy() {
          Object.assign(samplerDescriptor, {
            magFilter: "nearest",
            minFilter: "nearest",
            mipmapFilter: "nearest",
          });
          gui.updateDisplay();
        },
      };
      const presets = gui.addFolder("Presets");
      presets.open();
      presets.add(buttons, "initial").name("reset to initial");
      presets.add(buttons, "checkerboard").name("checkered floor");
      presets.add(buttons, "smooth").name("smooth (linear)");
      presets.add(buttons, "crunchy").name("crunchy (nearest)");

      const flangeFold = gui.addFolder("Plane settings");
      flangeFold.open();
      flangeFold.add(config, "flangeLogSize", 0, 10.0, 0.1).name("size = 2**");
      flangeFold.add(config, "highlightFlange");
      flangeFold.add(config, "animation", 0, 0.5);

      gui.width = 280;
      {
        const folder = gui.addFolder("GPUSamplerDescriptor");
        folder.open();

        const kAddressModes = ["clamp-to-edge", "repeat", "mirror-repeat"];
        folder.add(samplerDescriptor, "addressModeU", kAddressModes);
        folder.add(samplerDescriptor, "addressModeV", kAddressModes);

        const kFilterModes = ["nearest", "linear"];
        folder.add(samplerDescriptor, "magFilter", kFilterModes);
        folder.add(samplerDescriptor, "minFilter", kFilterModes);
        const kMipmapFilterModes = ["nearest", "linear"] as const;
        folder.add(samplerDescriptor, "mipmapFilter", kMipmapFilterModes);

        const ctlMin = folder.add(samplerDescriptor, "lodMinClamp", 0, 4, 0.1);
        const ctlMax = folder.add(samplerDescriptor, "lodMaxClamp", 0, 4, 0.1);
        ctlMin.onChange((value: number) => {
          if (samplerDescriptor.lodMaxClamp! < value) {
            ctlMax.setValue(value);
          }
        });
        ctlMax.onChange((value: number) => {
          if (samplerDescriptor.lodMinClamp! > value) {
            ctlMin.setValue(value);
          }
        });

        {
          const folder2 = folder.addFolder(
            'maxAnisotropy (set only if all "linear")',
          );
          folder2.open();
          const kMaxAnisotropy = 16;
          folder2.add(samplerDescriptor, "maxAnisotropy", 1, kMaxAnisotropy, 1);
        }
      }
    }

    const kCanvasSize = 200;
    const kViewportGridSize = 4;
    const kViewportGridStride = Math.floor(kCanvasSize / kViewportGridSize);
    const kViewportSize = kViewportGridStride - 2;

    canvas.width = canvas.height = kCanvasSize;

    context.configure({
      device,
      format: presentationFormat,
      alphaMode: "premultiplied",
    });

    const kTextureMipLevels = 4;
    const kTextureBaseSize = 16;
    const checkerboard = device.createTexture({
      label: "Checkerboard Texture",
      format: "rgba8unorm",
      usage: GPUTextureUsage.COPY_DST | GPUTextureUsage.TEXTURE_BINDING,
      size: [kTextureBaseSize, kTextureBaseSize],
      mipLevelCount: 4,
    });
    const checkerboardView = checkerboard.createView({
      label: "Checkerboard Texture View",
    });

    const kColorForLevel = [
      [255, 255, 255, 255],
      [30, 136, 229, 255],
      [255, 193, 7, 255],
      [216, 27, 96, 255],
    ];
    for (let mipLevel = 0; mipLevel < kTextureMipLevels; ++mipLevel) {
      const size = 2 ** (kTextureMipLevels - mipLevel);
      const data = new Uint8Array(size * size * 4);
      for (let y = 0; y < size; ++y) {
        for (let x = 0; x < size; ++x) {
          data.set(
            (x + y) % 2 ? kColorForLevel[mipLevel] : [0, 0, 0, 255],
            (y * size + x) * 4,
          );
        }
      }
      device.queue.writeTexture(
        { texture: checkerboard, mipLevel },
        data,
        { bytesPerRow: size * 4 },
        [size, size],
      );
    }

    const showTextureModule = device.createShaderModule({
      label: "Show Texture Shader Module",
      code: showTextureWGSL,
    });
    const showTexturePipeline = device.createRenderPipeline({
      label: "Show Texture Render Pipeline",
      layout: "auto",
      vertex: { module: showTextureModule },
      fragment: {
        module: showTextureModule,
        targets: [{ format: presentationFormat }],
      },
      primitive: { topology: "triangle-list" },
    });

    const showTextureBG = device.createBindGroup({
      label: "Show Texture Bind Group",
      layout: showTexturePipeline.getBindGroupLayout(0),
      entries: [{ binding: 0, resource: checkerboardView }],
    });

    const texturedSquareModule = device.createShaderModule({
      label: "Textured Square Shader Module",
      code: texturedSquareWGSL,
    });

    const texturedSquarePipeline = device.createRenderPipeline({
      label: "Textured Square Render Pipeline",
      layout: "auto",
      vertex: {
        module: texturedSquareModule,
        constants: { kTextureBaseSize, kViewportSize },
      },
      fragment: {
        module: texturedSquareModule,
        targets: [{ format: presentationFormat }],
      },
      primitive: { topology: "triangle-list" },
    });
    const texturedSquareBGL = texturedSquarePipeline.getBindGroupLayout(0);

    const bufConfig = device.createBuffer({
      label: "Configuration Buffer",
      usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.UNIFORM,
      size: 128,
    });
    const kCameraDist = 3;
    const viewProj = mat4.translate(
      mat4.perspective(2 * Math.atan(1 / kCameraDist), 1, 0.1, 100),
      [0, 0, -kCameraDist],
    );
    device.queue.writeBuffer(bufConfig, 0, viewProj);

    const bufMatrices = device.createBuffer({
      label: "Matrices Buffer",
      usage: GPUBufferUsage.STORAGE,
      size: kMatrices.byteLength,
      mappedAtCreation: true,
    });
    new Float32Array(bufMatrices.getMappedRange()).set(kMatrices);
    bufMatrices.unmap();

    function frame() {
      updateConfigBuffer();

      const sampler = device.createSampler({
        label: "Sampler",
        ...samplerDescriptor,
        maxAnisotropy:
          samplerDescriptor.minFilter === "linear" &&
          samplerDescriptor.magFilter === "linear" &&
          samplerDescriptor.mipmapFilter === "linear"
            ? samplerDescriptor.maxAnisotropy
            : 1,
      });

      const bindGroup = device.createBindGroup({
        label: "Textured Square Bind Group",
        layout: texturedSquareBGL,
        entries: [
          { binding: 0, resource: { buffer: bufConfig } },
          { binding: 1, resource: { buffer: bufMatrices } },
          { binding: 2, resource: sampler },
          { binding: 3, resource: checkerboardView },
        ],
      });

      const textureView = context.getCurrentTexture().createView({
        label: "Current Texture View",
      });

      const commandEncoder = device.createCommandEncoder({
        label: "Command Encoder",
      });

      const renderPassDescriptor: GPURenderPassDescriptor = {
        label: "Render Pass Descriptor",
        colorAttachments: [
          {
            view: textureView,
            clearValue: [0.2, 0.2, 0.2, 1.0],
            loadOp: "clear",
            storeOp: "store",
          },
        ],
      };

      const pass = commandEncoder.beginRenderPass(renderPassDescriptor);
      pass.setPipeline(texturedSquarePipeline);
      pass.setBindGroup(0, bindGroup);
      for (let i = 0; i < kViewportGridSize ** 2 - 1; ++i) {
        const vpX = kViewportGridStride * (i % kViewportGridSize) + 1;
        const vpY = kViewportGridStride * Math.floor(i / kViewportGridSize) + 1;
        pass.setViewport(vpX, vpY, kViewportSize, kViewportSize, 0, 1);
        pass.draw(6, 1, 0, i);
      }
      pass.setPipeline(showTexturePipeline);
      pass.setBindGroup(0, showTextureBG);
      const kLastViewport = (kViewportGridSize - 1) * kViewportGridStride + 1;
      pass.setViewport(kLastViewport, kLastViewport, 32, 32, 0, 1);
      pass.draw(6, 1, 0, 0);
      pass.setViewport(kLastViewport + 32, kLastViewport, 16, 16, 0, 1);
      pass.draw(6, 1, 0, 1);
      pass.setViewport(kLastViewport + 32, kLastViewport + 16, 8, 8, 0, 1);
      pass.draw(6, 1, 0, 2);
      pass.setViewport(kLastViewport + 32, kLastViewport + 24, 4, 4, 0, 1);
      pass.draw(6, 1, 0, 3);
      pass.end();

      device.queue.submit([commandEncoder.finish()]);
    }
    return frame;
  });

  return (
    <View style={{ flex: 1 }}>
      <Canvas ref={ref} style={{ flex: 1 }} />
    </View>
  );
};
