export const SURFACE_VERSION: unique symbol = Symbol("nsh-webgpu.surfaceVersion");

export function surfaceVersion(canvas: object): number {
  const read = (canvas as { [SURFACE_VERSION]?: () => number })[SURFACE_VERSION];
  return typeof read === "function" ? read() : 0;
}
