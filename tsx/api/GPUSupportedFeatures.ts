import { internal } from "../internal/object";

export class GPUSupportedFeatures implements ReadonlySet<string> {
  readonly #names: Set<string>;

  constructor(token: unknown, names: Iterable<string>) {
    internal(token);
    this.#names = new Set(names);
  }

  get size(): number {
    return this.#names.size;
  }

  has(name: string): boolean {
    return this.#names.has(name);
  }

  forEach(callback: (value: string, key: string, set: ReadonlySet<string>) => void, thisArg?: unknown): void {
    for (const name of this.#names) callback.call(thisArg, name, name, this);
  }

  entries(): SetIterator<[string, string]> {
    return this.#names.entries();
  }

  keys(): SetIterator<string> {
    return this.#names.keys();
  }

  values(): SetIterator<string> {
    return this.#names.values();
  }

  [Symbol.iterator](): SetIterator<string> {
    return this.#names.values();
  }

  get [Symbol.toStringTag](): string {
    return "GPUSupportedFeatures";
  }
}

export class WGSLLanguageFeatures extends GPUSupportedFeatures {
  override get [Symbol.toStringTag](): string {
    return "WGSLLanguageFeatures";
  }
}
