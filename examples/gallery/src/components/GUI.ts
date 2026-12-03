/* eslint-disable @typescript-eslint/no-explicit-any */
export interface GUIParams {
  autoPlace?: boolean | undefined;
  closed?: boolean | undefined;
  closeOnTop?: boolean | undefined;
  hideable?: boolean | undefined;

  load?: any;
  name?: string | undefined;
  preset?: string | undefined;
  width?: number | undefined;
}

export class GUI {
  width = 0;
  height = 0;
  isOpen = false;

  static CLASS_AUTO_PLACE: string;
  static CLASS_AUTO_PLACE_CONTAINER: string;
  static CLASS_MAIN: string;
  static CLASS_CONTROLLER_ROW: string;
  static CLASS_TOO_TALL: string;
  static CLASS_CLOSED: string;
  static CLASS_CLOSE_BUTTON: string;
  static CLASS_CLOSE_TOP: string;
  static CLASS_CLOSE_BOTTOM: string;
  static CLASS_DRAG: string;
  static DEFAULT_WIDTH: number;
  static TEXT_CLOSED: string;
  static TEXT_OPEN: string;

  constructor(_option?: GUIParams) {}

  __controllers: GUIController[] = [];
  __folders: { [folderName: string]: GUI } = {};

  open() {
    this.isOpen = true;
  }

  addFolder(propName: string) {
    this.__folders[propName] = new GUI();
    return this;
  }

  add<T extends object>(
    _target: T,
    _propName: keyof T,
    ..._args: any[]
  ): GUIController {
    return new GUIController();
  }

  updateDisplay() {}
}

class GUIController {
  _name: string = "";
  _value: any = null;

  constructor() {}

  listen(): GUIController {
    return this;
  }
  remove(): GUIController {
    return this;
  }

  onChange(_fnc: (value?: any) => void): GUIController {
    return this;
  }
  onFinishChange(_fnc: (value?: any) => void): GUIController {
    return this;
  }

  setValue(_value: any): GUIController {
    return this;
  }
  getValue(): any {
    return this._value;
  }

  name(name: string): GUIController {
    this._name = name;
    return this;
  }
}
