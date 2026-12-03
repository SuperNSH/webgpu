import { context, type JSX } from "nsh";
import { type DeviceState, useDevice } from "./hooks";

interface DeviceContextValue {
  device: GPUDevice | null;
  adapter: GPUAdapter | null;
}

const DeviceContext = context<DeviceContextValue | null>(null);

export interface DeviceProviderProps {
  children?: JSX.Element;
  adapterOptions?: GPURequestAdapterOptions;
  deviceDescriptor?: GPUDeviceDescriptor;
}

export const GPUDeviceProvider = (props: DeviceProviderProps): JSX.Element => {
  const state: DeviceState = useDevice(props.adapterOptions, props.deviceDescriptor);
  return (
    <If when={state.device}>
      {(device) => (
        <DeviceContext.Provider value={{ device: device(), adapter: state.adapter }}>
          {props.children}
        </DeviceContext.Provider>
      )}
    </If>
  );
};

export const useMainDevice = (): DeviceContextValue => {
  const ctx = DeviceContext();
  if (!ctx) {
    throw new Error("No DeviceContext found.");
  }
  return ctx;
};
