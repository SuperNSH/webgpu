import { describe, expect, test } from "nsh/test";
import { GPUAdapter } from "nsh-webgpu";

describe("requestAdapter featureLevel", () => {
  test("accepts omitted, core, and compatibility feature levels", async () => {
    expect((await navigator.gpu.requestAdapter()) instanceof GPUAdapter).toBe(true);
    expect((await navigator.gpu.requestAdapter({ featureLevel: "core" })) instanceof GPUAdapter).toBe(true);
    expect((await navigator.gpu.requestAdapter({ featureLevel: "compatibility" })) instanceof GPUAdapter).toBe(true);
  });

  test("returns null for an unknown featureLevel", async () => {
    expect(await navigator.gpu.requestAdapter({ featureLevel: "foobar" })).toBe(null);
  });

  test("rejects a non-string featureLevel with TypeError", async () => {
    await expect(
      navigator.gpu.requestAdapter({ featureLevel: 123 as unknown as string }),
    ).rejects.toMatchObject({ name: "TypeError" });
  });
});
