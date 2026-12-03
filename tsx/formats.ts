import { platform } from "nsh";

export const getPreferredHighBitDepthCanvasFormat = (): GPUTextureFormat => {
  return platform.os === "android" ? "rgb10a2unorm" : "rgba16float";
};
