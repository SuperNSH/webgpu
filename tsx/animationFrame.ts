export const requestAnimationFrame = (callback: (timestamp: number) => void): number =>
  globalThis.requestAnimationFrame(callback);

export const cancelAnimationFrame = (handle: number): void => {
  globalThis.cancelAnimationFrame(handle);
};
