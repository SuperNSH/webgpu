export class WGSLError extends Error {
  line: number;
  column: number;

  constructor(message: string, line = 0, column = 0) {
    super(message);
    this.name = "WGSLError";
    this.line = line;
    this.column = column;
  }

  toString(): string {
    return `${this.name} at line ${this.line}, column ${this.column}: ${this.message}`;
  }
}

export function parseUint32(value: string, line: number): number {
  try {
    const trimmed = value.trim().replace(/u$/, "");

    if (trimmed.startsWith("0x")) {
      return parseInt(trimmed.slice(2), 16);
    } else {
      return parseInt(trimmed, 10);
    }
  } catch (e) {
    console.error(e);
    throw new WGSLError(`Cannot parse '${value}' as u32`, line);
  }
}

const includeCache = new Map<string, Promise<string | null>>();

export async function fetchInclude(name: string): Promise<string | null> {
  const cached = includeCache.get(name);
  if (cached) {
    return cached;
  }

  const fetchPromise = (async () => {
    try {
      const url = `https://compute-toys.github.io/include/${name}.wgsl`;
      const response = await fetch(url);

      if (!response.ok) {
        console.error(
          `Failed to fetch include ${name}: ${response.statusText}`,
        );
        return null;
      }

      return await response.text();
    } catch (error) {
      console.error(`Error fetching include ${name}:`, error);
      return null;
    }
  })();

  includeCache.set(name, fetchPromise);
  return fetchPromise;
}

export function countNewlines(text: string): number {
  return (text.match(/\n/g) || []).length;
}
