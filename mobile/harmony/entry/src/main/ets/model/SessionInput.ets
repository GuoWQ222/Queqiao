import { inputMethod } from '@kit.IMEKit';
import { vibrator } from '@kit.SensorServiceKit';
import { Engine } from './Engine';
import { InputMode, SessionChoices } from './Choices';
import { Keys } from './Keys';
import { Box, PictureLayout } from './PictureLayout';

const LONG_PRESS_MS = 500;
const DOUBLE_TAP_MS = 300;
const TWO_FINGER_TAP_MS = 250;
/** Mouse counts per vp of finger movement at sensitivity 1, while moves go as movement. */
const COUNTS_PER_VP = 3;
/** A finger moved less than this (vp) is a tap, not a drag (the system's touch slop on phones). */
const TOUCH_SLOP = 8;

/** The touchpad's gain for a finger moving `speed` vp per ms: 1.2 slow, up to 3.2 for a fling. */
export function touchpadGain(speed: number): number {
  return 1.2 + Math.min(2, speed * 1.6);
}

/** Two-finger scrolling's speed-up for fingers moving `speed` vp per ms. */
export function scrollBoost(speed: number): number {
  return speed < 0.6 ? 1 : (speed < 1.2 ? 2 : 3);
}

/**
 * The touches and typing of the session turned into the PC's mouse and keys (the Android app's SessionView.kt). Two
 * ways to use the mouse: touch (a finger is the pointer: tap to click where it lands, hold for a right click, drag to
 * drag; zoomed in, a finger's drag moves the picture) and mouse (the screen is a touchpad moving a pointer drawn on the
 * picture, in that PC's own pointer shape). Two fingers scroll, pinch zooms the picture and moves it. While that PC
 * hides its pointer (a game, a video) moves go as movement, not as positions ("game mouse"). A keyboard attached to
 * the phone sends its keys as the PC's scancodes; a mouse attached to it moves that PC's pointer where it points and
 * its buttons are the PC's.
 *
 * The phone's own keyboard comes through HarmonyOS's input method framework as for a text field of our own: every
 * input method composes as it does anywhere (Pinyin, handwriting, voice) and only what it commits goes to the PC.
 */
export class SessionInput {
  readonly layout: PictureLayout = new PictureLayout();
  private engine: Engine;
  private choices: SessionChoices;
  /** The picture's place changed (zoom, pan): the view puts the XComponent there. */
  onLayout: () => void = () => {
  };
  /** The pointer drawn in mouse mode moved. */
  onPointer: () => void = () => {
  };
  /** The phone's keyboard went away by itself (its own hide key). */
  onKeyboardHidden: () => void = () => {
  };
  /**
   * A finger's gesture changed the zoom or moved the zoomed picture: the zoom (1 = fitted) and the picture's point at
   * the view's centre (0..1 each way), kept for the next session with this PC.
   */
  onZoomed: (zoom: number, cx: number, cy: number) => void = () => {
  };
  /** A zoom to put back (restoreZoom) once the picture's size is known: zoom, centre x, centre y. */
  private pendingZoom: Array<number> = [];
  /** The zoom and the picture's offset as a touch gesture began: changed by it, onZoomed is told at its end. */
  private gestureFrom: Array<number> = [1, 0, 0];

  // The pointer in mouse mode (and of a mouse attached to the phone), 0..1 on the remote screen.
  pointerX: number = 0.5;
  pointerY: number = 0.5;
  /** That PC hides its pointer: nothing drawn, and moves go as movement when the game mouse is on. */
  pointerHidden: boolean = false;
  /** A mouse attached to the phone moved lately: its pointer is drawn. */
  mouseInUse: boolean = false;

  // The gesture being made.
  private points: Map<number, Array<number>> = new Map<number, Array<number>>();
  private downTime: number = 0;
  private downX: number = 0;
  private downY: number = 0;
  private lastX: number = 0;
  private lastY: number = 0;
  private lastTime: number = 0;
  private fingers: number = 0;
  private maxFingers: number = 0;
  private moved: boolean = false;
  private dragging: boolean = false;
  private leftDown: boolean = false;
  private pinchStart: number = 0;
  private zoomStart: number = 1;
  private twoStartX: number = 0;
  private twoStartY: number = 0;
  private panStartX: number = 0;
  private panStartY: number = 0;
  private wheelRest: number = 0;
  private lastTapTime: number = 0;
  private longPress: number = -1;
  private deltaRestX: number = 0;
  private deltaRestY: number = 0;
  private keyboardOn: boolean = false;
  private keyboardListening: boolean = false;
  /**
   * The gesture is touch mode's in a zoomed-in picture (pansPicture when the finger came down, or when a pinch left one
   * finger; a user's report, 2026-12-05: the zoomed picture moved only with two fingers): a finger's move moves the
   * picture, as the phone's own photos do, and nothing goes to that PC; a tap still clicks where it lands. A hold makes
   * the finger that PC's (held): lifted, a right click; moved, a drag with the left button from where it came down. At
   * the whole picture a finger's move stays a drag, as before.
   */
  private zoomedTouch: boolean = false;
  /** The hold came in a zoomed picture (zoomedTouch): a move now drags on that PC, a lift right-clicks. */
  private held: boolean = false;

  constructor(engine: Engine, choices: SessionChoices) {
    this.engine = engine;
    this.choices = choices;
  }

  /** While moves go as movement. */
  private get relative(): boolean {
    return this.pointerHidden && this.choices.gameMouse;
  }

  /** A finger's move would move the picture (zoomedTouch): touch mode, that PC's pointer shown, zoomed in. */
  private pansPicture(): boolean {
    return this.choices.mode === InputMode.Touch && !this.relative && this.layout.zoom > 1;
  }

  // Every input to the PC goes through these: nothing in view only.

  private move(x: number, y: number): void {
    if (!this.choices.viewOnly) {
      this.engine.move(x, y);
    }
  }

  private button(name: string, down: boolean): void {
    if (!this.choices.viewOnly) {
      this.engine.button(name, down);
    }
  }

  private wheel(notches: number): void {
    if (!this.choices.viewOnly) {
      this.engine.wheel(notches);
    }
  }

  key(code: number, down: boolean, extended: boolean = Keys.extended(code)): void {
    if (!this.choices.viewOnly) {
      this.engine.key(code, extended, down);
    }
  }

  /** Relative movement in mouse counts, the fractions kept for the next move. */
  private delta(dx: number, dy: number): void {
    if (this.choices.viewOnly) {
      return;
    }
    this.deltaRestX += dx;
    this.deltaRestY += dy;
    const x = Math.trunc(this.deltaRestX);
    const y = Math.trunc(this.deltaRestY);
    if (x !== 0 || y !== 0) {
      this.deltaRestX -= x;
      this.deltaRestY -= y;
      this.engine.delta(x, y);
    }
  }

  /** Types `text` on the PC as characters, in any language and whatever the PC's keyboard layout. */
  type(text: string): void {
    if (text.length > 0 && !this.choices.viewOnly) {
      this.engine.typeText(text);
    }
  }

  tap(code: number): void {
    this.key(code, true);
    this.key(code, false);
  }

  /** Key combinations: all keys down in order, then up in reverse. */
  combo(codes: Array<number>): void {
    for (const c of codes) {
      this.key(c, true);
    }
    for (let i = codes.length - 1; i >= 0; i--) {
      this.key(codes[i], false);
    }
  }

  private shown(): Box {
    return this.layout.shown();
  }

  private placeAgain(): void {
    this.layout.clampPan();
    this.onLayout();
  }

  /**
   * The zoom kept from the last session with this PC: `zoom` (1 = fitted) with the picture's point `cx`, `cy` (0..1)
   * at the view's centre, as soon as the picture's size is known (zoomWhenSized).
   */
  restoreZoom(zoom: number, cx: number, cy: number): void {
    this.pendingZoom = [zoom, cx, cy];
    this.zoomWhenSized();
  }

  /** The picture's or the view's size known: a kept zoom put back. */
  zoomWhenSized(): void {
    const p = this.pendingZoom;
    if (p.length < 3 || this.layout.pictureWidth <= 0 || this.layout.viewWidth <= 0 || this.layout.viewHeight <= 0) {
      return;
    }
    this.pendingZoom = [];
    this.layout.zoomAt(p[0], p[1], p[2]);
    this.placeAgain();
  }

  /** The picture's size from the decoder: a zoomed picture of another size keeps the same point in the middle. */
  pictureSize(width: number, height: number): void {
    const keep = this.layout.zoom > 1 && this.layout.pictureWidth > 0 ? this.layout.centre() : [];
    this.layout.pictureWidth = width;
    this.layout.pictureHeight = height;
    if (keep.length === 2) {
      this.layout.zoomAt(this.layout.zoom, keep[0], keep[1]);
    }
    this.zoomWhenSized();
  }

  // Touches (vp, relative to the session view).

  touch(event: TouchEvent): void {
    if (event.source === SourceType.Mouse) {
      return;
    }
    const now = Date.now();
    const changed = event.changedTouches.length > 0 ? event.changedTouches[0] : event.touches[0];
    if (changed === undefined) {
      return;
    }
    switch (event.type) {
      case TouchType.Down:
        for (const t of event.changedTouches) {
          this.points.set(t.id, [t.x, t.y]);
        }
        if (this.points.size === 1) {
          this.gestureFrom = [this.layout.zoom, this.layout.panX, this.layout.panY];
          this.firstDown(changed.x, changed.y, now);
        } else {
          this.otherDown(now);
        }
        break;
      case TouchType.Move:
        for (const t of event.touches) {
          if (this.points.has(t.id)) {
            this.points.set(t.id, [t.x, t.y]);
          }
        }
        this.moveTo(changed.x, changed.y, now);
        break;
      case TouchType.Up:
      case TouchType.Cancel:
        for (const t of event.changedTouches) {
          this.points.delete(t.id);
        }
        if (this.points.size === 0) {
          this.allUp(changed.x, changed.y, now, event.type === TouchType.Up);
          const from = this.gestureFrom;
          if (from[0] !== this.layout.zoom || from[1] !== this.layout.panX || from[2] !== this.layout.panY) {
            const centre = this.layout.centre();
            this.onZoomed(this.layout.zoom, centre[0], centre[1]);
          }
        } else {
          if (this.points.size === 1 && this.fingers >= 2) {
            this.oneLeft(now);
          }
          this.fingers = this.points.size;
        }
        break;
      default:
        break;
    }
  }

  private firstDown(x: number, y: number, now: number): void {
    this.downTime = now;
    this.downX = x;
    this.downY = y;
    this.lastX = x;
    this.lastY = y;
    this.lastTime = now;
    this.fingers = 1;
    this.maxFingers = 1;
    this.moved = false;
    this.dragging = false;
    this.zoomedTouch = this.pansPicture();
    this.held = false;
    // Mouse mode: a second tap held right after a tap drags (the touchpad's double tap and drag).
    if (this.choices.mode === InputMode.Mouse && now - this.lastTapTime < DOUBLE_TAP_MS) {
      this.dragging = true;
      this.press(true);
    } else {
      this.cancelLongPress();
      this.longPress = setTimeout(() => this.onLongPress(), LONG_PRESS_MS);
    }
    // Touch mode: the pointer to the finger (not while that PC hides it: a game's view would jump; nor in a zoomed
    // picture, where the finger may only move the picture: the pointer goes there on a tap or a hold).
    if (this.choices.mode === InputMode.Touch && !this.relative && !this.zoomedTouch) {
      const r = this.layout.toRemote(x, y);
      this.move(r[0], r[1]);
    }
  }

  /**
   * One finger left of two or more: its moves go on from where it is, not from the two fingers' middle (the pointer
   * jumped by that in mouse mode). In a picture zoomed in by now, it moves the picture.
   */
  private oneLeft(now: number): void {
    this.points.forEach((p: Array<number>) => {
      this.lastX = p[0];
      this.lastY = p[1];
      this.downX = p[0];
      this.downY = p[1];
    });
    this.lastTime = now;
    this.zoomedTouch = this.pansPicture();
  }

  private twoPoints(): Array<Array<number>> {
    const out: Array<Array<number>> = [];
    this.points.forEach((p: Array<number>) => {
      if (out.length < 2) {
        out.push(p);
      }
    });
    return out;
  }

  private otherDown(now: number): void {
    this.cancelLongPress();
    this.fingers = this.points.size;
    this.maxFingers = Math.max(this.maxFingers, this.fingers);
    if (this.fingers === 2) {
      if (this.leftDown && !this.dragging) {
        this.press(false);
      }
      // A second finger ends a hold's drag: it is a pinch or a two-finger move now.
      this.held = false;
      const two = this.twoPoints();
      this.pinchStart = SessionInput.spread(two);
      this.zoomStart = this.layout.zoom;
      this.twoStartX = (two[0][0] + two[1][0]) / 2;
      this.twoStartY = (two[0][1] + two[1][1]) / 2;
      this.panStartX = this.layout.panX;
      this.panStartY = this.layout.panY;
      this.lastX = this.twoStartX;
      this.lastY = this.twoStartY;
      this.lastTime = now;
      this.wheelRest = 0;
    }
  }

  private static spread(two: Array<Array<number>>): number {
    return Math.hypot(two[0][0] - two[1][0], two[0][1] - two[1][1]);
  }

  private moveTo(x: number, y: number, now: number): void {
    if (this.fingers >= 2 && this.points.size >= 2) {
      this.twoFingers(now);
      return;
    }
    if (this.fingers !== 1) {
      return;
    }
    if (!this.moved && Math.hypot(x - this.downX, y - this.downY) > TOUCH_SLOP) {
      this.moved = true;
      this.cancelLongPress();
      if (this.zoomedTouch && !this.held) {
        // A zoomed picture follows the finger from where it came down.
        this.lastX = this.downX;
        this.lastY = this.downY;
      } else if (this.zoomedTouch) {
        // After the hold: the left button down where the finger came down, then the drag.
        const r = this.layout.toRemote(this.downX, this.downY);
        this.move(r[0], r[1]);
        this.press(true);
      } else if (this.choices.mode === InputMode.Touch && !this.leftDown && !this.relative) {
        // Touch mode drags with the button down; while that PC hides its pointer a drag only moves (looks).
        this.press(true);
      }
    }
    if (this.moved) {
      const dt = Math.max(1, now - this.lastTime);
      if (this.zoomedTouch && !this.held) {
        this.layout.panX += x - this.lastX;
        this.layout.panY += y - this.lastY;
        this.placeAgain();
      } else if (this.relative) {
        this.delta((x - this.lastX) * COUNTS_PER_VP * this.choices.sensitivity,
          (y - this.lastY) * COUNTS_PER_VP * this.choices.sensitivity);
      } else if (this.choices.mode === InputMode.Touch) {
        const r = this.layout.toRemote(x, y);
        this.move(r[0], r[1]);
      } else {
        const s = this.shown();
        // Touchpad: the pointer moves by the finger's movement, faster for faster fingers (vp per ms).
        const speed = Math.hypot(x - this.lastX, y - this.lastY) / dt;
        const gain = touchpadGain(speed);
        this.pointerX = Math.min(1, Math.max(0, this.pointerX + (x - this.lastX) / s.width * gain));
        this.pointerY = Math.min(1, Math.max(0, this.pointerY + (y - this.lastY) / s.height * gain));
        this.move(this.pointerX, this.pointerY);
        this.followPointer();
        this.onPointer();
      }
    }
    this.lastX = x;
    this.lastY = y;
    this.lastTime = now;
  }

  /** Two fingers: pinch zooms, moving together scrolls (or moves the zoomed picture). */
  private twoFingers(now: number): void {
    const two = this.twoPoints();
    const cx = (two[0][0] + two[1][0]) / 2;
    const cy = (two[0][1] + two[1][1]) / 2;
    const ratio = SessionInput.spread(two) / Math.max(1, this.pinchStart);
    if (Math.abs(ratio - 1) > 0.08 || this.layout.zoom !== this.zoomStart) {
      this.moved = true;
      this.layout.zoom = Math.min(5, Math.max(1, this.zoomStart * ratio));
      this.layout.panX = this.panStartX + (cx - this.twoStartX);
      this.layout.panY = this.panStartY + (cy - this.twoStartY);
      this.placeAgain();
    } else if (this.layout.zoom > 1) {
      this.moved = true;
      this.layout.panX = this.panStartX + (cx - this.twoStartX);
      this.layout.panY = this.panStartY + (cy - this.twoStartY);
      this.placeAgain();
    } else {
      // Scroll: about one notch per 40 vp, in the direction of the fingers (as the phone's own lists scroll), more
      // for faster fingers, in high-resolution steps.
      const dy = cy - this.lastY;
      if (Math.abs(cy - this.twoStartY) > TOUCH_SLOP) {
        this.moved = true;
      }
      if (this.moved) {
        const dt = Math.max(1, now - this.lastTime);
        this.wheelRest += dy / 40 * 120 * scrollBoost(Math.abs(dy) / dt);
        const notches = Math.trunc(this.wheelRest);
        if (notches !== 0) {
          this.wheel(notches);
          this.wheelRest -= notches;
        }
      }
    }
    this.lastX = cx;
    this.lastY = cy;
    this.lastTime = now;
  }

  private allUp(x: number, y: number, now: number, up: boolean): void {
    this.cancelLongPress();
    const quick = now - this.downTime < TWO_FINGER_TAP_MS;
    if (this.maxFingers === 2 && quick && !this.moved) {
      // Two-finger tap: right click.
      this.click('right');
    } else if (this.maxFingers === 1) {
      if (this.leftDown) {
        this.press(false);
      } else if (!this.moved && up) {
        if (this.choices.mode === InputMode.Touch && !this.relative) {
          const r = this.layout.toRemote(x, y);
          this.move(r[0], r[1]);
        }
        if (this.held) {
          // A hold in a zoomed picture, lifted where it was: a right click there.
          this.click('right');
        } else {
          this.click('left');
          this.lastTapTime = now;
        }
      }
    }
    if (this.leftDown) {
      this.press(false);
    }
    this.fingers = 0;
    this.dragging = false;
    this.held = false;
  }

  /** Keeps the pointer in view while zoomed (mouse mode). */
  private followPointer(): void {
    if (this.layout.zoom <= 1) {
      return;
    }
    const s = this.shown();
    const px = s.left + this.pointerX * s.width;
    const py = s.top + this.pointerY * s.height;
    const margin = 40;
    let changed = false;
    if (px < margin) {
      this.layout.panX += margin - px;
      changed = true;
    }
    if (px > this.layout.viewWidth - margin) {
      this.layout.panX -= px - (this.layout.viewWidth - margin);
      changed = true;
    }
    if (py < margin) {
      this.layout.panY += margin - py;
      changed = true;
    }
    if (py > this.layout.viewHeight - margin) {
      this.layout.panY -= py - (this.layout.viewHeight - margin);
      changed = true;
    }
    if (changed) {
      this.placeAgain();
    }
  }

  private cancelLongPress(): void {
    if (this.longPress !== -1) {
      clearTimeout(this.longPress);
      this.longPress = -1;
    }
  }

  private onLongPress(): void {
    this.longPress = -1;
    if (this.moved || this.fingers !== 1) {
      return;
    }
    try {
      vibrator.startVibration({ type: 'time', duration: 25 }, { id: 0, usage: 'touch' }).catch(() => {
      });
    } catch (e) {
    }
    if (this.zoomedTouch) {
      // Zoomed in: the finger is that PC's from now on; what it does next says which button (held).
      this.held = true;
      return;
    }
    if (this.choices.mode === InputMode.Touch && !this.relative) {
      // Hold: right click where the finger is.
      this.click('right');
      this.moved = true;
    } else {
      // Hold: the left button down, drag with the finger (while that PC hides its pointer, in touch mode too).
      this.press(true);
      this.dragging = true;
      this.moved = true;
    }
  }

  private press(down: boolean): void {
    this.leftDown = down;
    this.button('left', down);
  }

  private click(name: string): void {
    this.button(name, true);
    this.button(name, false);
  }

  // A mouse attached to the phone (USB, Bluetooth): it moves that PC's pointer where it points on the picture, its
  // buttons are that PC's.

  mouse(event: MouseEvent): void {
    switch (event.action) {
      case MouseAction.Move:
      case MouseAction.Hover:
        this.mouseAt(event.x, event.y);
        break;
      case MouseAction.Press:
      case MouseAction.Release: {
        this.mouseAt(event.x, event.y);
        const name = SessionInput.buttonName(event.button);
        if (name.length > 0) {
          this.button(name, event.action === MouseAction.Press);
        }
        break;
      }
      default:
        break;
    }
  }

  private static buttonName(button: MouseButton): string {
    switch (button) {
      case MouseButton.Left:
        return 'left';
      case MouseButton.Right:
        return 'right';
      case MouseButton.Middle:
        return 'middle';
      case MouseButton.Back:
        return 'x1';
      case MouseButton.Forward:
        return 'x2';
      default:
        return '';
    }
  }

  private mouseAt(x: number, y: number): void {
    this.mouseInUse = true;
    const r = this.layout.toRemote(x, y);
    this.pointerX = r[0];
    this.pointerY = r[1];
    if (!this.relative) {
      this.move(r[0], r[1]);
    }
    this.onPointer();
  }

  // Keys of a keyboard attached to the phone: the PC's keys going down and up (shortcuts, held keys in games); the
  // PC's own layout and input method decide the characters.

  keyEvent(event: KeyEvent): boolean {
    if (event.type !== KeyType.Down && event.type !== KeyType.Up) {
      return false;
    }
    const found = Keys.forKeyCode(event.keyCode);
    if (found === null) {
      return false;
    }
    this.key(found[0] as number, event.type === KeyType.Down, found[1] as boolean);
    return true;
  }

  // The phone's keyboard.

  /** Text a keyboard committed: a new line is the Enter key, the rest typed as characters. */
  private sendTyped(text: string): void {
    const lines = text.split('\n');
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].length > 0) {
        this.type(lines[i]);
      }
      if (i < lines.length - 1) {
        this.tap(Keys.ENTER);
      }
    }
  }

  /**
   * The phone's keyboard shown (or put away) for the PC: a plain text field of our own to the input method framework,
   * always empty, so the keyboard has nothing of its own to correct; deleting is the PC's Backspace (Delete forward),
   * Enter its Enter, the cursor keys its arrows.
   */
  async showKeyboard(show: boolean): Promise<boolean> {
    const controller = inputMethod.getController();
    if (!show) {
      this.keyboardOn = false;
      try {
        await controller.detach();
      } catch (e) {
      }
      return true;
    }
    if (!this.keyboardListening) {
      this.keyboardListening = true;
      controller.on('insertText', (text: string) => this.sendTyped(text));
      controller.on('deleteLeft', (length: number) => {
        for (let i = 0; i < Math.max(1, length); i++) {
          this.tap(Keys.BACKSPACE);
        }
      });
      controller.on('deleteRight', (length: number) => {
        for (let i = 0; i < Math.max(1, length); i++) {
          this.tap(Keys.DELETE);
        }
      });
      controller.on('sendFunctionKey', (key: inputMethod.FunctionKey) => {
        this.tap(Keys.ENTER);
      });
      controller.on('moveCursor', (direction: inputMethod.Direction) => {
        switch (direction) {
          case inputMethod.Direction.CURSOR_UP:
            this.tap(Keys.UP);
            break;
          case inputMethod.Direction.CURSOR_DOWN:
            this.tap(Keys.DOWN);
            break;
          case inputMethod.Direction.CURSOR_LEFT:
            this.tap(Keys.LEFT);
            break;
          default:
            this.tap(Keys.RIGHT);
            break;
        }
      });
      controller.on('sendKeyboardStatus', (status: inputMethod.KeyboardStatus) => {
        if (status === inputMethod.KeyboardStatus.HIDE && this.keyboardOn) {
          this.keyboardOn = false;
          this.onKeyboardHidden();
        }
      });
      // An empty field: nothing left or right of the cursor for the keyboard to look at.
      controller.on('getLeftTextOfCursor', (length: number) => '');
      controller.on('getRightTextOfCursor', (length: number) => '');
      controller.on('getTextIndexAtCursor', () => 0);
    }
    try {
      await controller.attach(true, {
        inputAttribute: {
          textInputType: inputMethod.TextInputType.TEXT,
          enterKeyType: inputMethod.EnterKeyType.NONE
        }
      });
      this.keyboardOn = true;
      return true;
    } catch (e) {
      return false;
    }
  }

  /** The keyboard's listeners gone (the session's end). */
  release(): void {
    this.cancelLongPress();
    if (this.keyboardListening) {
      const controller = inputMethod.getController();
      try {
        controller.off('insertText');
        controller.off('deleteLeft');
        controller.off('deleteRight');
        controller.off('sendFunctionKey');
        controller.off('moveCursor');
        controller.off('sendKeyboardStatus');
        controller.off('getLeftTextOfCursor');
        controller.off('getRightTextOfCursor');
        controller.off('getTextIndexAtCursor');
        controller.detach().catch(() => {
        });
      } catch (e) {
      }
      this.keyboardListening = false;
    }
  }
}
