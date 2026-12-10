import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type NativeBufferResizeMode, NativeBufferView, type NativeBufferViewRef } from "nsh-webgpu";

interface Entry {
  devicePixelContentBoxSize?: { inlineSize: number; blockSize: number }[];
  contentRect: { width: number; height: number };
}

const events = signal<string[]>([]);
const record = (event: string) => {
  events.set([...events(), event]);
};

// The page a browser would have: the headless runner has no DOM.
class FakeCanvas {
  id = "";
  width = 300;
  height = 150;
  style: Record<string, string> = {};
  parentElement: object | null = null;
  getContext() {
    const context = {
      globalCompositeOperation: "source-over",
      drawImage: (_source: unknown, x: number, y: number, width: number, height: number) =>
        record(`draw ${context.globalCompositeOperation} ${x},${y} ${width}x${height}`),
    };
    return context;
  }
}
const canvases: FakeCanvas[] = [];
let resized: ((entries: Entry[]) => void) | null = null;
Object.assign(globalThis, {
  devicePixelRatio: 2,
  document: {
    getElementById: (id: string) => canvases.find((canvas) => canvas.id === id) ?? null,
    querySelector: (selector: string) => {
      const host = {
        appendChild: (canvas: FakeCanvas) => {
          record(`canvas in ${selector}`);
          canvas.parentElement = host;
          canvases.push(canvas);
        },
      };
      return host;
    },
    createElement: () => new FakeCanvas(),
  },
  ResizeObserver: class {
    constructor(callback: (entries: Entry[]) => void) {
      resized = callback;
    }
    observe(_element: unknown, options?: { box: string }) {
      record(`observe ${options?.box ?? "content-box"}`);
      if (options) throw new TypeError("no such box");
    }
    disconnect() {
      record("disconnect");
    }
  },
});

function App() {
  const shown = signal(true);
  const mode = signal<NativeBufferResizeMode | undefined>(undefined);
  let view = null as NativeBufferViewRef | null;

  const present = (frame: object) => {
    try {
      view?.present(frame as CanvasImageSource);
      record("presented");
    } catch (error) {
      record((error as Error).message);
    }
  };
  const look = () => {
    const { width, height, style } = canvases[0];
    record(`${width}x${height} ${style.width} ${style.height} ${style.objectFit} ${style.pointerEvents}`);
  };
  const actions: Record<string, () => void> = {
    bitmap: () => present({ width: 8, height: 6 }),
    video: () => present({ videoWidth: 20, videoHeight: 10, width: 1, height: 1 }),
    empty: () => present({ width: 0, height: 6 }),
    stretch: () => mode.set(undefined),
    contain: () => mode.set("contain"),
    topLeft: () => mode.set("topLeft"),
    device: () =>
      resized?.([
        { devicePixelContentBoxSize: [{ inlineSize: 201, blockSize: 99 }], contentRect: { width: 100, height: 50 } },
      ]),
    content: () => resized?.([{ contentRect: { width: 100.4, height: 50 } }]),
    look,
    toggle: () => shown.update((s) => !s),
  };

  return (
    <View class="flex-1 gap-2 p-4">
      {Object.entries(actions).map(([name, run]) => (
        <Button testID={name} onPress={run}>
          <Text>{name}</Text>
        </Button>
      ))}
      <View style={{ width: 100, height: 50 }}>
        {shown() ? (
          <NativeBufferView
            ref={(made) => {
              view = made;
              record(`view ${made.viewId}`);
            }}
            style={{ flex: 1 }}
            resizeMode={mode()}
            onPixelSizeChange={({ width, height }) => record(`size ${width}x${height}`)}
          />
        ) : (
          <View style={{ flex: 1 }} />
        )}
      </View>
      <Text>{`events: ${events().join(" | ")}`}</Text>
    </View>
  );
}

mount(App);
