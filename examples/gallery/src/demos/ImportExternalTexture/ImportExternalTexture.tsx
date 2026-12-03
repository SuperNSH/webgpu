import { cleanup, pixelRatio, platform, signal, Text, View } from "nsh";
import { Canvas, createTestVideoFrame, type NativeBuffer } from "nsh-webgpu";
import { StyleSheet } from "../../components/StyleSheet";
import { useWebGPU } from "../../harness/useWebGPU";

const PixelRatio = { get: () => pixelRatio() };

const SHADER = `
struct VsOut {
  @builtin(position) position: vec4f,
  @location(0) uv: vec2f,
};

struct Uniforms {
  uvScale: vec2f,
};

@group(0) @binding(0) var srcTex: texture_external;
@group(0) @binding(1) var srcSampler: sampler;
@group(0) @binding(2) var<uniform> u: Uniforms;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
  var positions = array<vec2f, 3>(
    vec2f(-1.0, -3.0),
    vec2f(-1.0,  1.0),
    vec2f( 3.0,  1.0),
  );
  var uvs = array<vec2f, 3>(
    vec2f(0.0, 2.0),
    vec2f(0.0, 0.0),
    vec2f(2.0, 0.0),
  );
  var out: VsOut;
  out.position = vec4f(positions[vid], 0.0, 1.0);
  out.uv = uvs[vid];
  return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
  let uv = vec2f(0.5) + (in.uv - vec2f(0.5)) * u.uvScale;
  return textureSampleBaseClampToEdge(srcTex, srcSampler, uv);
}
`;


const FRAME_WIDTH = 640;
const FRAME_HEIGHT = 360;

export const ImportExternalTexture = () => {
  const error = signal<string | null>(null);
  let closeFrame = () => {};
  cleanup(() => closeFrame());

  const ref = useWebGPU(({ context, device, presentationFormat, canvas }) => {
    canvas.width = canvas.clientWidth * PixelRatio.get();
    canvas.height = canvas.clientHeight * PixelRatio.get();

    const frame = createTestVideoFrame(FRAME_WIDTH, FRAME_HEIGHT) as NativeBuffer & { plane(index?: number): Uint8Array };
    const frameTexture = device.createTexture({
      label: "test-video-frame",
      size: [frame.width, frame.height],
      format: "bgra8unorm",
      usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
    });
    device.queue.writeTexture(
      { texture: frameTexture },
      frame.plane(0),
      { bytesPerRow: frame.width * 4 },
      [frame.width, frame.height],
    );

    let source: unknown = frameTexture;
    if (platform.os === "web") {
      const { VideoFrame } = globalThis as unknown as {
        VideoFrame: new (data: Uint8Array, init: object) => { close(): void };
      };
      const video = new VideoFrame(frame.plane(0), {
        format: "BGRX",
        codedWidth: frame.width,
        codedHeight: frame.height,
        timestamp: 0,
      });
      closeFrame = () => video.close();
      source = video;
    }

    const module = device.createShaderModule({ code: SHADER });
    const pipeline = device.createRenderPipeline({
      layout: "auto",
      vertex: { module, entryPoint: "vs_main" },
      fragment: {
        module,
        entryPoint: "fs_main",
        targets: [{ format: presentationFormat }],
      },
      primitive: { topology: "triangle-list" },
    });
    const sampler = device.createSampler({
      magFilter: "linear",
      minFilter: "linear",
    });
    const uniformBuffer = device.createBuffer({
      size: 16,
      usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
    });

    const computeUvScale = (texW: number, texH: number): [number, number] => {
      const canvasAR = canvas.width / canvas.height;
      const texAR = texW / texH;
      if (texAR > canvasAR) {
        return [canvasAR / texAR, 1];
      } else {
        return [1, texAR / canvasAR];
      }
    };

    const currentFrame = frame;
    let lastDims: [number, number] | null = null;

    return () => {

      let externalTex: GPUExternalTexture | null = null;
      if (currentFrame) {
        try {
          externalTex = device.importExternalTexture({
            source: source as GPUExternalTextureDescriptor["source"],
            label: "video-frame",
          });
        } catch (e) {
          error.set(e instanceof Error ? e.message : String(e));
          throw e;
        }
      }

      const encoder = device.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [
          {
            view: context.getCurrentTexture().createView(),
            clearValue: { r: 0, g: 0, b: 0, a: 1 },
            loadOp: "clear",
            storeOp: "store",
          },
        ],
      });

      if (externalTex && currentFrame) {
        if (
          !lastDims ||
          lastDims[0] !== currentFrame.width ||
          lastDims[1] !== currentFrame.height
        ) {
          const [sx, sy] = computeUvScale(
            currentFrame.width,
            currentFrame.height,
          );
          device.queue.writeBuffer(
            uniformBuffer,
            0,
            new Float32Array([sx, sy]),
          );
          lastDims = [currentFrame.width, currentFrame.height];
        }
        const bindGroup = device.createBindGroup({
          layout: pipeline.getBindGroupLayout(0),
          entries: [
            { binding: 0, resource: externalTex },
            { binding: 1, resource: sampler },
            { binding: 2, resource: { buffer: uniformBuffer } },
          ],
        });
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, bindGroup);
        pass.draw(3);
      }

      pass.end();
      device.queue.submit([encoder.finish()]);
      queueMicrotask(() => (externalTex as unknown as { destroy(): void } | null)?.destroy());
    };
  });

  return (
    <View style={{ flex: 1 }}>
      <Canvas ref={ref} style={{ flex: 1 }} />
      <If when={error()}>
        {(message) => (
          <View style={styles.errorContainer}>
            <Text style={styles.errorText}>{message()}</Text>
          </View>
        )}
      </If>
    </View>
  );
};

const styles = StyleSheet.create({
  errorContainer: { position: "absolute", left: 0, right: 0, top: 0, bottom: 0, padding: 16, justifyContent: "center" },
  errorText: { color: "red", fontSize: 14 },
});
