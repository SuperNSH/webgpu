import { expect, open, test } from "nsh/test";

async function opened() {
  const app = await open("./native-buffer-web.app.tsx", { platform: "web" });
  const events = () =>
    (app.texts().find((text) => text.startsWith("events: ")) ?? "")
      .slice("events: ".length)
      .split(" | ");
  await app.waitUntil(() => events().includes("observe content-box"));
  const press = async (...names: string[]) => {
    const before = events().length;
    for (const name of names) await app.press(`id:${name}`);
    return events().slice(before);
  };
  return { events, press };
}

test("on the web a NativeBufferView is a canvas in its view, and gives its ref once that is there", async () => {
  const { events } = await opened();
  expect(events()).toEqual([
    'canvas in [data-testid="rnwgpu-native-buffer-view-1"]',
    "view 1",
    "observe device-pixel-content-box",
    "observe content-box",
  ]);
});

test("present() copies an image source at its own size", async () => {
  const { press } = await opened();
  expect(await press("bitmap", "look")).toEqual(["draw copy 0,0 8x6", "presented", "8x6 100% 100% fill none"]);
  expect(await press("video", "look")).toEqual(["draw copy 0,0 20x10", "presented", "20x10 100% 100% fill none"]);
  const [refused, after] = await press("empty", "look");
  expect(refused).toContain("that has a size");
  expect(after).toContain("20x10");
});

test("resizeMode lays the canvas out", async () => {
  const { press } = await opened();
  expect(await press("contain", "look")).toEqual(["300x150 100% 100% contain none"]);
  expect((await press("topLeft", "bitmap", "look")).pop()).toBe("8x6 4px 3px fill none");
  expect(await press("stretch", "look")).toEqual(["8x6 100% 100% fill none"]);
});

test("onPixelSizeChange reports the view's size in pixels, once each", async () => {
  const { press } = await opened();
  expect(await press("device", "device", "content")).toEqual(["size 201x99", "size 201x100"]);
});

test("a view that is gone drops what is presented", async () => {
  const { press } = await opened();
  expect(await press("toggle", "bitmap")).toEqual(["disconnect", "presented"]);
});
