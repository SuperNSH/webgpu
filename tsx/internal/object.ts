import { Wgpu } from "./native";

export const HANDLE: unique symbol = Symbol.for("nsh-webgpu.handle");

export const INTERNAL: unique symbol = Symbol("nsh-webgpu.internal");

export interface Handled {
  readonly [HANDLE]: number;
}

export function internal(token: unknown): void {
  if (token !== INTERNAL) throw new TypeError("Illegal constructor");
}

let deadIds: number[] = [];
let flushScheduled = false;

function flushDead(): void {
  flushScheduled = false;
  if (deadIds.length === 0) return;
  const batch = deadIds;
  deadIds = [];
  try {
    Wgpu.releaseMany(batch);
  } catch {
  }
}

export function enqueueRelease(id: number): void {
  deadIds.push(id);
  if (!flushScheduled) {
    flushScheduled = true;
    queueMicrotask(flushDead);
  }
}

const finalizer =
  typeof FinalizationRegistry === "function"
    ? new FinalizationRegistry<number>(enqueueRelease)
    : undefined;

export function track(object: object, id: number): void {
  finalizer?.register(object, id);
}

export function isHandled(value: unknown): value is Handled {
  return typeof value === "object" && value !== null && HANDLE in value;
}

export function handleOf(value: unknown, what: string): number {
  if (!isHandled(value)) throw new TypeError(`Expected a ${what}, got ${String(value)}`);
  return value[HANDLE];
}

export function handleOfKind(value: unknown, what: string, entry: string): number {
  const id = handleOf(value, what);
  if ((value as { [Symbol.toStringTag]?: unknown })[Symbol.toStringTag] !== what) {
    throw new TypeError(`object ${id} is not a ${entry}`);
  }
  return id;
}

export class ObjectBase implements Handled {
  label: string;
  readonly [HANDLE]: number;

  constructor(token: unknown, id: number, label: string | undefined) {
    internal(token);
    this[HANDLE] = id;
    this.label = label ?? "";
    track(this, id);
  }
}
