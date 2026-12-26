export const U32_MAX = 0xffffffff;
export const U64_MAX = Number.MAX_SAFE_INTEGER;

export function enforceRange(value: unknown, what: string, max: number = U64_MAX): number {
  if (typeof value === "number" && (value >>> 0) === value && value <= max) {
    return value === 0 ? 0 : value;
  }
  const n = Number(value);
  if (!Number.isFinite(n)) throw new TypeError(`${what}: ${String(value)} is not a finite integer`);
  const t = Math.trunc(n);
  if (t < 0 || t > max) throw new TypeError(`${what}: ${String(value)} is outside [0, ${max}]`);
  return t + 0;
}

export function optionalRange(value: unknown, what: string, max: number = U64_MAX): number | undefined {
  return value === undefined ? undefined : enforceRange(value, what, max);
}

export function withIntegers<T extends object>(
  dict: T | undefined | null,
  what: string,
  members: readonly (readonly [keyof T & string, number])[],
): T {
  if (dict !== undefined && dict !== null && typeof dict !== "object") {
    throw new TypeError(`${what}: expected a dictionary, got ${String(dict)}`);
  }
  const out = { ...(dict ?? {}) } as Record<string, unknown>;
  for (const [name, max] of members) {
    if (out[name] !== undefined) out[name] = enforceRange(out[name], `${what}.${name}`, max);
  }
  return out as T;
}
