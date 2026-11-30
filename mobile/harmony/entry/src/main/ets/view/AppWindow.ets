import { display, window } from '@kit.ArkUI';
import { K } from '../model/Models';

/** The app's main window: how it turns, whether it stays on, the system's bars. */
export class AppWindow {
  static main: window.Window | null = null;

  static attach(win: window.Window): void {
    AppWindow.main = win;
    const size = (rect: window.Rect) => {
      // In vp: the display's pixels per vp (the UI may not be there yet for px2vp).
      let density = 3;
      try {
        density = display.getDefaultDisplaySync().densityPixels;
      } catch (e) {
      }
      AppStorage.setOrCreate<boolean>(K.landscape, rect.width > rect.height);
      AppStorage.setOrCreate<number>(K.windowWidth, rect.width / density);
      AppStorage.setOrCreate<number>(K.windowHeight, rect.height / density);
    };
    try {
      size(win.getWindowProperties().windowRect);
      win.on('windowSizeChange', (s: window.Size) => {
        const rect: window.Rect = { left: 0, top: 0, width: s.width, height: s.height };
        size(rect);
      });
    } catch (e) {
    }
    AppWindow.orientation(window.Orientation.AUTO_ROTATION_RESTRICTED);
  }

  static orientation(orientation: window.Orientation): void {
    AppWindow.main?.setPreferredOrientation(orientation).catch(() => {
    });
  }

  /** The phone stays awake while it shows the PC. */
  static keepScreenOn(on: boolean): void {
    AppWindow.main?.setWindowKeepScreenOn(on).catch(() => {
    });
  }

  /**
   * The system's bars hidden during a session (the picture reaches the screen's edges, and a drag along the top edge
   * goes to the PC, not to the notification panel), shown again after it.
   */
  static immersive(on: boolean): void {
    const win = AppWindow.main;
    if (win === null) {
      return;
    }
    win.setWindowLayoutFullScreen(on).catch(() => {
    });
    win.setWindowSystemBarEnable(on ? [] : ['status', 'navigation']).catch(() => {
    });
  }
}
