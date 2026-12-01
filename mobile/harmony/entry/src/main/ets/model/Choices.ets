import { common } from '@kit.AbilityKit';
import { preferences } from '@kit.ArkData';
import { window } from '@kit.ArkUI';
import { TabPlace } from './RailTab';

const RAIL_HIDDEN = 'rail_hidden';
const TAB_PORTRAIT = 'rail_tab_portrait';
const TAB_LANDSCAPE = 'rail_tab_landscape';
const SHOW_FIGURES = 'show_figures';
const GAME_MOUSE = 'game_mouse';
const SENSITIVITY = 'sensitivity';
const GUIDE_SEEN = 'guide_seen';
const TURNING = 'turning';

/** The control center's pages. */
export enum ControlPage { Main, SuperScreen, Display, Security, More, Shortcuts, Network }

/** The page a back goes to: More for the network status (it opens from there), else the main page. */
export function parentPage(page: ControlPage): ControlPage {
  return page === ControlPage.Network ? ControlPage.More : ControlPage.Main;
}

/**
 * How the phone may turn during a session, chosen in the session's tools and kept for the next one: as the phone's
 * own setting (auto-rotate on or off), or held in landscape or portrait whichever way the phone is held.
 */
export enum Turning { Auto = 'auto', Landscape = 'landscape', Portrait = 'portrait' }

export class Turnings {
  static readonly ALL: Array<Turning> = [Turning.Auto, Turning.Landscape, Turning.Portrait];

  static label(turning: Turning): string {
    switch (turning) {
      case Turning.Landscape:
        return 'turn_landscape';
      case Turning.Portrait:
        return 'turn_portrait';
      default:
        return 'turn_auto';
    }
  }

  /** The window's orientation for it (the "restricted" ones follow the phone's own rotation lock). */
  static orientation(turning: Turning): window.Orientation {
    switch (turning) {
      case Turning.Landscape:
        return window.Orientation.AUTO_ROTATION_LANDSCAPE_RESTRICTED;
      case Turning.Portrait:
        return window.Orientation.AUTO_ROTATION_PORTRAIT_RESTRICTED;
      default:
        return window.Orientation.AUTO_ROTATION_RESTRICTED;
    }
  }
}

/** The session's input mode: the finger is the pointer, or the screen is a touchpad. */
export enum InputMode { Touch, Mouse }

/** The session's choices, for as long as the session screen is open (some kept for the next session). */
@Observed
export class SessionChoices {
  private prefs: preferences.Preferences;
  mode: InputMode = InputMode.Touch;
  turning: Turning = Turning.Auto;
  keyboard: boolean = false;
  /** Nothing goes to the PC: the picture only (zoom and pan still work). */
  viewOnly: boolean = false;
  /** The PC's sound plays on the phone. */
  phoneSound: boolean = true;
  /** The PC's own speakers are muted for the session. */
  pcMuted: boolean = false;
  /** The PC's monitors are dark for anyone there. */
  privacy: boolean = false;
  quality: string = 'balanced';
  fps: number = 60;
  /** The picture's short side at most (1080, 720), or 0: the PC's own size. */
  resolution: number = 0;
  /** The highest bitrate, kbit/s, instead of the quality's; 0: the quality's. */
  maxBitrate: number = 0;
  /** Windows' scale (%) chosen for a Super Screen; 0: from its size (superScaleFor). */
  superScale: number = 0;
  /** Moves go as movement while that PC hides its pointer (kept; on by default). */
  gameMouse: boolean = true;
  /** Mouse counts per vp, times this, while moves go as movement (kept; one of SENSITIVITIES). */
  sensitivity: number = 1;
  railHidden: boolean = false;
  /** Where the put-away rail's tab sits, upright and on its side (kept; the rail's own edge's middle at first). */
  tabPortrait: TabPlace = TabPlace.standard(false);
  tabLandscape: TabPlace = TabPlace.standard(true);
  showFigures: boolean = false;

  constructor(context: common.Context) {
    this.prefs = preferences.getPreferencesSync(context, { name: 'session' });
    const turning = this.prefs.getSync(TURNING, Turning.Auto) as string;
    this.turning = turning === Turning.Landscape ? Turning.Landscape :
      turning === Turning.Portrait ? Turning.Portrait : Turning.Auto;
    this.gameMouse = this.prefs.getSync(GAME_MOUSE, true) as boolean;
    this.sensitivity = this.prefs.getSync(SENSITIVITY, 1) as number;
    this.railHidden = this.prefs.getSync(RAIL_HIDDEN, false) as boolean;
    this.tabPortrait = TabPlace.parse(this.prefs.getSync(TAB_PORTRAIT, '') as string) ?? TabPlace.standard(false);
    this.tabLandscape = TabPlace.parse(this.prefs.getSync(TAB_LANDSCAPE, '') as string) ?? TabPlace.standard(true);
    this.showFigures = this.prefs.getSync(SHOW_FIGURES, false) as boolean;
  }

  get guideSeen(): boolean {
    return this.prefs.getSync(GUIDE_SEEN, false) as boolean;
  }

  guideDone(): void {
    this.save(GUIDE_SEEN, true);
  }

  setTurning(turning: Turning): void {
    this.turning = turning;
    this.save(TURNING, turning);
  }

  setGameMouse(on: boolean): void {
    this.gameMouse = on;
    this.save(GAME_MOUSE, on);
  }

  setSensitivity(value: number): void {
    this.sensitivity = value;
    this.save(SENSITIVITY, value);
  }

  hideRail(hidden: boolean): void {
    this.railHidden = hidden;
    this.save(RAIL_HIDDEN, hidden);
  }

  tabPlace(landscape: boolean): TabPlace {
    return landscape ? this.tabLandscape : this.tabPortrait;
  }

  placeTab(landscape: boolean, place: TabPlace): void {
    if (landscape) {
      this.tabLandscape = place;
    } else {
      this.tabPortrait = place;
    }
    this.save(landscape ? TAB_LANDSCAPE : TAB_PORTRAIT, place.saved());
  }

  figuresOnPicture(show: boolean): void {
    this.showFigures = show;
    this.save(SHOW_FIGURES, show);
  }

  private save(key: string, value: preferences.ValueType): void {
    try {
      this.prefs.putSync(key, value);
      this.prefs.flush();
    } catch (e) {
    }
  }
}

/** The sensitivities offered while moves go as movement. */
export const SENSITIVITIES: Array<number> = [0.5, 1, 1.6, 2.5];

/** The scales offered for a Super Screen. */
export const SUPER_SCALES: Array<number> = [100, 125, 150, 200];

/** The bitrate caps offered, kbit/s (0: the quality's own). */
export const BITRATE_CAPS: Array<number> = [0, 5000, 10000, 20000, 40000];

/** The frame rates offered on a phone whose screen refreshes at most `maxHz`: 30 and 60, and 90 and 120 if shown. */
export function frameRates(maxHz: number): Array<number> {
  const rates = [30, 60];
  for (const rate of [90, 120]) {
    if (maxHz >= rate - 1) {
      rates.push(rate);
    }
  }
  return rates;
}

/**
 * The scale (%) for a Super Screen `lines` high, shown on a phone: things as large as on a laptop's 720 lines at 100 %
 * (720 -> 100 %, 1080 -> 150 %, 1440 -> 200 %), the nearest of SUPER_SCALES.
 */
export function superScaleFor(lines: number): number {
  let best = SUPER_SCALES[0];
  for (const scale of SUPER_SCALES) {
    if (Math.abs(scale - lines * 100 / 720) < Math.abs(best - lines * 100 / 720)) {
      best = scale;
    }
  }
  return best;
}

/** On mobile data, a picture this many Mbit/s for HIGH_DATA_MS asks whether to lower the quality (once a session). */
export const HIGH_DATA_MBPS = 8.0;
export const HIGH_DATA_MS = 5000;
export const HIGH_DATA_AGAIN_MS = 10 * 60000;
