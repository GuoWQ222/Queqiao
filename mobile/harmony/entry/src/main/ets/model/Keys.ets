/**
 * Keys by their set 1 scancodes (as the protocol sends them: the PC's keyboard layout decides the character), and
 * HarmonyOS's key codes (KeyCode of @ohos.multimodalInput.keyCode) mapped to them for a keyboard attached to the phone,
 * as the Android app's Keys.kt maps Android's.
 */
export class Keys {
  static readonly SHIFT: number = 0x2A;
  static readonly CTRL: number = 0x1D;
  static readonly ALT: number = 0x38;
  static readonly WIN: number = 0x5B; // extended
  static readonly ESC: number = 0x01;
  static readonly TAB: number = 0x0F;
  static readonly ENTER: number = 0x1C;
  static readonly BACKSPACE: number = 0x0E;
  static readonly SPACE: number = 0x39;
  static readonly DELETE: number = 0x53; // extended
  static readonly UP: number = 0x48; // extended
  static readonly DOWN: number = 0x50; // extended
  static readonly LEFT: number = 0x4B; // extended
  static readonly RIGHT: number = 0x4D; // extended
  static readonly HOME: number = 0x47; // extended
  static readonly END: number = 0x4F; // extended
  static readonly PAGE_UP: number = 0x49; // extended
  static readonly PAGE_DOWN: number = 0x51; // extended

  /** F1..F12. */
  static readonly F: Array<number> = [0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58];

  private static readonly EXTENDED: Array<number> = [0x5B, 0x53, 0x48, 0x50, 0x4B, 0x4D, 0x47, 0x4F, 0x49, 0x51];

  /** Which keys are extended (E0 prefix). */
  static extended(scancode: number): boolean {
    return Keys.EXTENDED.includes(scancode);
  }

  /** A HarmonyOS key code's scancode and whether it is extended, or null for a key the PC has no counterpart of. */
  static forKeyCode(code: number): Array<number | boolean> | null {
    const found = Keys.physical().get(code);
    return found === undefined ? null : found;
  }

  private static table: Map<number, Array<number | boolean>> | null = null;

  private static physical(): Map<number, Array<number | boolean>> {
    if (Keys.table !== null) {
      return Keys.table;
    }
    const t = new Map<number, Array<number | boolean>>();
    const put = (code: number, scancode: number, extended: boolean) => {
      t.set(code, [scancode, extended]);
    };
    // Digits 0..9 (KEYCODE_0 = 2000): 0 is the last key of the row.
    put(2000, 0x0B, false);
    for (let i = 1; i <= 9; i++) {
      put(2000 + i, 0x01 + i, false);
    }
    // Letters A..Z (KEYCODE_A = 2017).
    const letters = [0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
      0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C];
    for (let i = 0; i < letters.length; i++) {
      put(2017 + i, letters[i], false);
    }
    put(2012, Keys.UP, true); // DPAD_UP
    put(2013, Keys.DOWN, true);
    put(2014, Keys.LEFT, true);
    put(2015, Keys.RIGHT, true);
    put(2043, 0x33, false); // COMMA
    put(2044, 0x34, false); // PERIOD
    put(2045, Keys.ALT, false); // ALT_LEFT
    put(2046, Keys.ALT, true); // ALT_RIGHT
    put(2047, Keys.SHIFT, false); // SHIFT_LEFT
    put(2048, 0x36, false); // SHIFT_RIGHT
    put(2049, Keys.TAB, false);
    put(2050, Keys.SPACE, false);
    put(2054, Keys.ENTER, false);
    put(2055, Keys.BACKSPACE, false); // DEL
    put(2056, 0x29, false); // GRAVE
    put(2057, 0x0C, false); // MINUS
    put(2058, 0x0D, false); // EQUALS
    put(2059, 0x1A, false); // LEFT_BRACKET
    put(2060, 0x1B, false); // RIGHT_BRACKET
    put(2061, 0x2B, false); // BACKSLASH
    put(2062, 0x27, false); // SEMICOLON
    put(2063, 0x28, false); // APOSTROPHE
    put(2064, 0x35, false); // SLASH
    put(2067, 0x5D, true); // MENU
    put(2068, Keys.PAGE_UP, true);
    put(2069, Keys.PAGE_DOWN, true);
    put(2070, Keys.ESC, false);
    put(2071, Keys.DELETE, true); // FORWARD_DEL
    put(2072, Keys.CTRL, false); // CTRL_LEFT
    put(2073, Keys.CTRL, true); // CTRL_RIGHT
    put(2074, 0x3A, false); // CAPS_LOCK
    put(2075, 0x46, false); // SCROLL_LOCK
    put(2076, Keys.WIN, true); // META_LEFT
    put(2077, 0x5C, true); // META_RIGHT
    put(2079, 0x37, true); // SYSRQ
    put(2081, Keys.HOME, true); // MOVE_HOME
    put(2082, Keys.END, true); // MOVE_END
    put(2083, 0x52, true); // INSERT
    for (let i = 0; i < 12; i++) {
      put(2090 + i, Keys.F[i], false); // F1..F12
    }
    put(2102, 0x45, false); // NUM_LOCK
    // The number pad: 0 (2103), then 1..9.
    put(2103, 0x52, false);
    const pad = [0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49];
    for (let i = 0; i < pad.length; i++) {
      put(2104 + i, pad[i], false);
    }
    put(2113, 0x35, true); // NUMPAD_DIVIDE
    put(2114, 0x37, false); // NUMPAD_MULTIPLY
    put(2115, 0x4A, false); // NUMPAD_SUBTRACT
    put(2116, 0x4E, false); // NUMPAD_ADD
    put(2117, 0x53, false); // NUMPAD_DOT
    put(2119, Keys.ENTER, true); // NUMPAD_ENTER
    Keys.table = t;
    return t;
  }
}
