import { expect, open, test } from "nsh/test";

test("the Triangle and the Cube draw into their canvases", async () => {
  const app = await open("./App.tsx");
  await app.waitUntil(
    () => app.texts().some((t) => /^cube \(.*\): ([7-9]\d|\d{3,}) frames$/.test(t) || t.includes("failed")),
    { timeout: 30_000 },
  );
  const status = app.texts().find((t) => t.startsWith("WebGPU canvas:")) ?? "";
  console.log(`${status} | ${app.texts().find((t) => t.startsWith("cube")) ?? ""}`);
  expect(status).toMatch(/^WebGPU canvas: bgra8unorm triangle \d+x\d+ cube \d+x\d+ surface (attached|none)$/);
});
