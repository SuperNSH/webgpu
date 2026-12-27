import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { createNativeBufferFromPointer, NativeBufferView, type NativeBufferViewRef } from "nsh-webgpu";
import { Probe } from "headless/native";

function App() {
  const errors = signal("errors: none");
  const original = console.error;
  console.error = (...args: unknown[]) => {
    const text = args.map(String).join(" ");
    if (/handle|IOSurface|CVPixelBuffer|released/i.test(text)) errors.set(`errors: ${text}`);
    original(...args);
  };
  const first = Probe.pixelBuffer();
  const second = Probe.pixelBuffer();
  const base = [Probe.retainCount(first), Probe.retainCount(second)];
  const mounted = signal(true);
  const held = signal("held: unknown");
  const now = signal("now: unknown");
  const lone = signal("lone: not presented");
  let view: NativeBufferViewRef | null = null;

  const counts = () => `${Probe.retainCount(first) - base[0]} ${Probe.retainCount(second) - base[1]}`;
  const count = () => held.set(`held: ${counts()}`);
  const present = (pointer: string) => {
    const buffer = createNativeBufferFromPointer(BigInt(pointer));
    view!.present(buffer);
    buffer.release();
  };

  return (
    <View class="flex-1 gap-2 p-4">
      <Button
        testID="first"
        onPress={() => {
          present(first);
          count();
        }}
      >
        <Text>first</Text>
      </Button>
      <Button
        testID="replace"
        onPress={() => {
          present(first);
          present(second);
          count();
        }}
      >
        <Text>replace</Text>
      </Button>
      <Button testID="count" onPress={() => now.set(`now: ${counts()}`)}>
        <Text>count</Text>
      </Button>
      <Button
        testID="lone"
        onPress={() => {
          const pointer = Probe.pixelBuffer();
          present(pointer);
          Probe.releasePixelBuffer(pointer);
          requestAnimationFrame(() => lone.set("lone: drawn"));
        }}
      >
        <Text>lone</Text>
      </Button>
      <Button
        testID="unmount"
        onPress={() => {
          present(first);
          mounted.set(false);
        }}
      >
        <Text>unmount</Text>
      </Button>
      {mounted() ? (
        <NativeBufferView
          class="flex-1"
          ref={(made) => {
            view = made;
          }}
        />
      ) : (
        <Text>unmounted</Text>
      )}
      <Text>{held()}</Text>
      <Text>{now()}</Text>
      <Text>{lone()}</Text>
      <Text>{errors()}</Text>
    </View>
  );
}

mount(App);
