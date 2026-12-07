import type { TextStyle, ViewStyle } from "nsh";

export const StyleSheet = {
  create: <T extends Record<string, ViewStyle & TextStyle>>(styles: T): T => styles,
  absoluteFill: { position: "absolute", left: 0, top: 0, right: 0, bottom: 0 } as ViewStyle,
};
