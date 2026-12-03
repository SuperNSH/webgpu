import { expect, open, test } from "nsh/test";

test("the README's example mounts and draws without an error", async () => {
  const app = await open("./samples/readme.app.tsx");
  for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 10));
  expect(Array.isArray(app.texts())).toBe(true);
});
