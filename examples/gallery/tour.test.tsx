import { expect, open, test } from "nsh/test";
import { decodePng } from "./src/harness/png";

const DEMOS = [
  "HelloTriangle",
  "HelloTriangleMSAA",
  "ImageBlur",
  "ComputeToys",
  "Cube",
  "CanvasAPI",
  "Cubemap",
  "InstancedCube",
  "TexturedCube",
  "FractalCube",
  "Particles",
  "RenderBundles",
  "OcclusionQuery",
  "ReversedZ",
  "ComputeBoids",
  "MNISTInference",
  "ShadowMapping",
  "SamplerParameters",
  "DeferedRendering",
  "ABuffer",
  "Wireframe",
  "Resize",
  "GradientTiles",
  "StorageBufferVertices",
  "SixteenBitTextures",
];
const SKIPPED = ["Tests", "ThreeJS"];
const DIAGNOSTICS = ["SurfaceChurn", "RenderAfterUnmount", "ContextEdgeCases"];

const HOLD_MS = 3000;

test(
  "tour: every demo on screen, for the screenshots (real platforms only)",
  async () => {
    let desktop = true;
    try {
      const probe = await open("./App.tsx", { width: 390 });
      try {
        await probe.screenshot();
      } catch {
        console.log("tour skipped: headless");
        return;
      } finally {
        probe.dispose();
      }
    } catch {
      desktop = false;
    }
    const app = await open("./App.tsx", desktop ? { network: "live", width: 480, height: 640 } : { network: "live" });
    const shoot = async (name: string) => {
      console.log(`TOUR ${name}`);
      if (desktop) await app.screenshot(`tour/${name}.png`);
      else await app.wait(HOLD_MS);
    };
    const home = async () => {
      await app.back();
      await app.waitUntil(() => app.texts().includes("WebGPU Gallery"), { timeout: 60_000 });
    };
    await app.wait(1500);
    await shoot("Home");
    for (const screen of DEMOS) {
      await app.press(`id:open-${screen}`);
      if (screen === "CanvasAPI") {
        await app.wait(500);
        await app.press("id:check-surface");
      }
      if (screen === "MNISTInference") {
        await app.wait(4000);
        await app.drag("id:mnist-pad", { x: 0, y: 200 });
      }
      try {
        await app.waitUntil(
          () => app.texts().some((t) => / frame=| failed/.test(t) && t.startsWith(`probe ${screen}:`)),
          { timeout: 30_000 },
        );
      } catch {
      }
      await app.wait(1000);
      if (screen === "OcclusionQuery") {
        await app.waitUntil(() => app.texts().some((t) => /^(🟥|🟨|🟩|🟧|🟦|🟪)+$/u.test(t)), { timeout: 30_000 });
      }
      await shoot(screen);
      if (desktop && screen === "SixteenBitTextures") {
        const picture = decodePng(await app.screenshot());
        const at = (x: number) => {
          const i = (Math.round(picture.height * 0.4) * picture.width + Math.round(picture.width * x)) * 4;
          return [...picture.rgba.slice(i, i + 3)];
        };
        const [eight, sixteen] = [at(0.25), at(0.75)];
        console.log(`16-bit canvas: ${sixteen}, 8-bit: ${eight}`);
        for (let c = 0; c < 3; c++) expect(Math.abs(eight[c] - sixteen[c])).toBeLessThan(12);
      }
      await home();
    }
    for (const screen of SKIPPED) {
      await app.press(`id:open-${screen}`);
      await shoot(`skip-${screen}`);
      await home();
    }
    await app.press("id:open-Diagnostics");
    await shoot("Diagnostics");
    for (const screen of DIAGNOSTICS) {
      await app.press(`id:open-${screen}`);
      if (screen === "SurfaceChurn") await app.press("id:churn-toggle");
      if (screen === "ContextEdgeCases") {
        await app.press("id:edge-unconfigured");
        await app.press("id:edge-zero");
        await app.press("id:edge-unconfigure");
      }
      await app.wait(3000);
      await shoot(`diag-${screen}`);
      if (desktop && screen === "SurfaceChurn") {
        let drawn = 0;
        let last = false;
        const shots = 20;
        for (let i = 0; i < shots || (!last && i < 2 * shots); i++) {
          await app.wait(90);
          const picture = decodePng(await app.screenshot(`tour/diag-${screen}.png`));
          const at = (Math.round(picture.height * 0.6) * picture.width + Math.round(picture.width * 0.5)) * 4;
          const [r, g, b] = picture.rgba.slice(at, at + 3);
          last = Math.max(r, g, b) - Math.min(r, g, b) > 60;
          if (last && i < shots) drawn++;
        }
        console.log(`Surface Churn: drawn in ${drawn} of ${shots} pictures`);
        expect(last).toBe(true);
        expect(drawn).toBeGreaterThan(shots / 2);
      }
      expect(app.texts().filter((t) => t.startsWith("[device lost] unknown"))).toEqual([]);
      await app.back();
    }
    await home();
    await app.press("id:open-ImportExternalTexture");
    await app.wait(3000);
    await shoot("ImportExternalTexture");
    expect(app.texts().filter((t) => / failed/.test(t) && !t.includes("ERR_WEBGPU_UNSUPPORTED"))).toEqual([]);
    console.log("TOUR done");
  },
  20 * 60_000,
);
