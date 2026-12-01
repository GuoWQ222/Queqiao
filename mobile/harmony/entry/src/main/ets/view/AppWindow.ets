import { display, window } from '@kit.ArkUI';
import { Cutout, K } from '../model/Models';

/** The app's main window: how it turns, whether it stays on, the system's bars. */
export class AppWindow {
  static main: window.Window | null = null;

  static attach(win: window.Window): void {
    AppWindow.main = win;
    const size = (rect: window.Rect) => {
      const density = AppWindow.density();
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
    // The display's cutouts, which the session's tab keeps clear of; again whenever they change (the phone turned).
    try {
      AppWindow.cutout(win.getWindowAvoidArea(window.AvoidAreaType.TYPE_CUTOUT));
      win.on('avoidAreaChange', (change: window.AvoidAreaOptions) => {
        if (change.type === window.AvoidAreaType.TYPE_CUTOUT) {
          AppWindow.cutout(change.area);
        }
      });
    } catch (e) {
    }
    AppWindow.orientation(window.Orientation.AUTO_ROTATION_RESTRICTED);
  }

  /** The display's pixels per vp, for sizes in vp (the UI may not be there yet for px2vp). */
  private static density(): number {
    try {
      return display.getDefaultDisplaySync().densityPixels;
    } catch (e) {
      return 3;
    }
  }

  /** The window's cutouts (Cutout, in vp) from the system's area to avoid (pixels). */
  private static cutout(area: window.AvoidArea): void {
    const density = AppWindow.density();
    const cutout = new Cutout();
    if (area.leftRect.width > 0) {
      cutout.left = (area.leftRect.left + area.leftRect.width) / density;
    }
    if (area.topRect.height > 0) {
      cutout.top = (area.topRect.top + area.topRect.height) / density;
    }
    if (area.rightRect.width > 0) {
      cutout.rightFrom = area.rightRect.left / density;
    }
    if (area.bottomRect.height > 0) {
      cutout.bottomFrom = area.bottomRect.top / density;
    }
    AppStorage.setOrCreate<Cutout>(K.cutout, cutout);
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
