import { display } from '@kit.ArkUI';
import queqiao from 'libqueqiao.so';
import { Icons } from '../common/Icons';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';
import {
  ActionRow, ChoiceRow, GoldButton, IconView, PageRow, SectionTitle, Segmented, SwitchRow, Tile
} from '../common/Widgets';
import {
  BITRATE_CAPS, ControlPage, frameRates, InputMode, parentPage, SENSITIVITIES, SessionChoices, SUPER_SCALES,
  superScaleFor, Turning, Turnings
} from '../model/Choices';
import { Engine } from '../model/Engine';
import { Keys } from '../model/Keys';
import {
  Cutout, Decoding, Device, Figures, frameDelayMs, K, RelayChoice, RelayServer, Screens, SessionState, SuperScreen
} from '../model/Models';
import { TabPoint, TabRoom } from '../model/RailTab';
import { SessionInput } from '../model/SessionInput';
import { Dialogs } from './Dialogs';
import { AppWindow } from './AppWindow';

/*
 * The session's controls (the Android app's SessionControls.kt): a quick rail on the screen's edge (the right in
 * landscape, the bottom in portrait), put away to a magpie tab that can be dragged to any edge, and the control center
 * it opens: quick tiles, the input mode, and pages for the picture, security and privacy, shortcut keys and the
 * network. Also the figures on the picture and the gesture guide.
 */

const RAIL = 68;
const BAR = 64;
/** The put-away rail's tab: its size, and how far it sits past the edge (vp; the rest stays to be tapped). */
const TAB = 44;
const TAB_OUT = 14;
/** How far the tab keeps from the corners along an edge (a screen's rounded corners). */
const TAB_MARGIN = 8;
/** A finger moved less than this (vp) on the tab is a tap, not a drag (the system's touch slop on phones). */
const TAB_SLOP = 8;
const TAB_SLIDE_MS = 200;
/** The share of the screen's height the session tools may cover at most (portrait). */
const TOOLS_MAX_SHARE = 0.6;

/** What the controls do: the core's commands, the keys and the keyboard, the phone's sound. */
export class SessionActions {
  private choices: SessionChoices;
  private input: SessionInput;

  constructor(choices: SessionChoices, input: SessionInput) {
    this.choices = choices;
    this.input = input;
  }

  disconnect(): void {
    Engine.get().disconnect();
  }

  keys(codes: Array<number>): void {
    this.input.combo(codes);
  }

  keyboard(): void {
    const show = !this.choices.keyboard;
    this.choices.keyboard = show;
    this.input.showKeyboard(show).then((ok: boolean) => {
      if (!ok && show) {
        this.choices.keyboard = false;
        Engine.toast(Res.s('keyboard_none'));
      }
    });
  }

  /** Auto-rotate, then held in landscape, then in portrait, then auto again. */
  rotate(): void {
    const all = Turnings.ALL;
    const next = all[(all.indexOf(this.choices.turning) + 1) % all.length];
    this.choices.setTurning(next);
    AppWindow.orientation(Turnings.orientation(next));
  }

  viewOnly(): void {
    this.choices.viewOnly = !this.choices.viewOnly;
  }

  phoneSound(): void {
    this.choices.phoneSound = !this.choices.phoneSound;
    queqiao.audioMute(!this.choices.phoneSound);
    this.choices.keep();
  }

  mutePc(mute: boolean): void {
    this.choices.pcMuted = mute;
    Engine.get().muteSpeakers(mute);
    this.choices.keep();
  }

  /** Whether the PC's speakers, muted from here, go back to how they were when the session ends (kept). */
  restorePcSound(on: boolean): void {
    this.choices.restorePcSound = on;
    Engine.get().restoreSpeakers(on);
    this.choices.keep();
  }

  /** The input mode (touch or mouse), kept. */
  mode(mode: InputMode): void {
    this.choices.mode = mode;
    this.choices.keep();
  }

  /**
   * The choices kept from the last sessions, sent once the first picture is here: those that differ from what a
   * session starts with (the PC's own size, 60 fps, balanced, the quality's bitrate, its speakers on, no Super Screen,
   * the whole picture: SessionInput.restoreZoom).
   */
  sendKept(): void {
    if (this.choices.fps !== 60 || this.choices.quality !== 'balanced') {
      Engine.get().picture(this.choices.fps, this.choices.quality);
    }
    if (this.choices.resolution !== 0) {
      Engine.get().resolution(this.choices.resolution);
    }
    if (this.choices.maxBitrate !== 0) {
      Engine.get().maxBitrate(this.choices.maxBitrate);
    }
    if (this.choices.pcMuted) {
      Engine.get().muteSpeakers(true);
    }
    // The PC puts its speakers back unless told otherwise (also when they are muted later on).
    if (!this.choices.restorePcSound) {
      Engine.get().restoreSpeakers(false);
    }
    // This PC's Super Screen, on when its last session ended (the person agreed to it then), and its zoom.
    if (this.choices.superScreenOn) {
      this.superScreen(true);
    }
    const zoom = this.choices.zoom();
    if (zoom[0] > 1) {
      this.input.restoreZoom(zoom[0], zoom[1], zoom[2]);
    }
  }

  privacy(on: boolean): void {
    this.choices.privacy = on;
    Engine.get().remote(on ? 'privacy_on' : 'privacy_off');
  }

  lock(): void {
    Engine.get().remote('lock');
  }

  /** Ctrl+Alt+Del is input too: nothing in view only. */
  ctrlAltDel(): void {
    if (!this.choices.viewOnly) {
      Engine.get().remote('ctrl_alt_del');
    }
  }

  picture(fps: number, quality: string): void {
    const fpsChanged = fps !== this.choices.fps;
    this.choices.fps = fps;
    this.choices.quality = quality;
    this.choices.keep();
    Engine.get().picture(fps, quality);
    // A Super Screen on refreshes at the session's frame rate: changed with it.
    const now = AppStorage.get<SuperScreen>(K.superScreen) ?? new SuperScreen();
    if (fpsChanged && now.on) {
      Engine.get().superScreen(now.width, now.height, fps,
        this.choices.superScale > 0 ? this.choices.superScale : superScaleFor(now.height));
    }
  }

  maxBitrate(kbit: number): void {
    this.choices.maxBitrate = kbit;
    this.choices.keep();
    Engine.get().maxBitrate(kbit);
  }

  resolution(shortSide: number): void {
    this.choices.resolution = shortSide;
    this.choices.keep();
    Engine.get().resolution(shortSide);
  }

  screen(n: number): void {
    Engine.get().showScreen(n);
  }

  /**
   * Super Screen on: a virtual screen on the PC of this phone's own resolution as it is now, held on its side (long
   * side x short side; even numbers), at the session's frame rate, the chosen scale or one from its size. Off: the
   * PC's own screens again.
   */
  superScreen(on: boolean): void {
    this.choices.setSuperScreenOn(on);
    if (!on) {
      Engine.get().superScreen(0, 0, 0, 0);
      return;
    }
    let long = 1920;
    let short = 1080;
    try {
      const d = display.getDefaultDisplaySync();
      long = Math.max(d.width, d.height);
      short = Math.min(d.width, d.height);
    } catch (e) {
    }
    const width = Math.min(7680, Math.max(640, long - (long % 2)));
    const height = Math.min(4320, Math.max(480, short - (short % 2)));
    Engine.get().superScreen(width, height, this.choices.fps,
      this.choices.superScale > 0 ? this.choices.superScale : superScaleFor(height));
  }

  /** A new scale: at once on the Super Screen that is on (the virtual screen stays). */
  superScale(scale: number, now: SuperScreen): void {
    this.choices.setSuperScale(scale);
    if (now.on) {
      Engine.get().superScreen(now.width, now.height, this.choices.fps, scale);
    }
  }
}

/** The phone screen's refresh rate (60 when it cannot be read). */
function phoneRefresh(): number {
  try {
    return Math.max(60, display.getDefaultDisplaySync().refreshRate);
  } catch (e) {
    return 60;
  }
}

function delayColor(rttMs: number | null): string {
  if (rttMs === null) {
    return Q.NightMuted;
  }
  return rttMs < 120 ? Q.Online : (rttMs < 250 ? Q.Gold : Q.Danger);
}

/** One button of the quick rail: its icon (or the magpie) over its label, gold when on. */
@Component
struct RailItem {
  @Prop label: string = '';
  @Prop on: boolean = false;
  @Prop active: boolean = true;
  @Prop icon: string = '';
  @Prop magpie: boolean = false;
  onTap: () => void = () => {
  };

  build() {
    Column() {
      if (this.magpie) {
        Image($r('app.media.magpie')).width(26).height(26)
      } else {
        IconView({ path: this.icon, color: this.on ? Q.Gold : Q.NightText, side: 24 })
      }
      Text(this.label).fontColor(this.on ? Q.Gold : Q.NightText).fontSize(11).maxLines(1).margin({ top: 4 })
    }
    .constraintSize({ minWidth: 52 })
    .padding(6)
    .borderRadius(12)
    .backgroundColor(this.on ? Q.NightSelected : Color.Transparent)
    .opacity(this.active ? 1 : 0.35)
    .enabled(this.active)
    .onClick(() => this.onTap())
  }
}

/** The quick rail: Controls, Keyboard, Desktop (Win+D), Windows (Win+Tab); it hides to a magpie tab. */
@Component
export struct QuickRail {
  @ObjectLink choices: SessionChoices;
  @Prop landscape: boolean = false;
  @Prop panelOpen: boolean = false;
  @StorageProp(K.cutout) cutout: Cutout = new Cutout();
  /** The room the tab moves in: the session's whole view (vp), as measured. */
  @State roomWidth: number = 0;
  @State roomHeight: number = 0;
  /** Where a finger holds the tab (its centre, vp), while one does. */
  @State held: boolean = false;
  @State heldX: number = 0;
  @State heldY: number = 0;
  private grabX: number = 0;
  private grabY: number = 0;
  actions: SessionActions | null = null;
  onControls: () => void = () => {
  };

  /** The tab's room now, clear of the display's cutouts (at most a quarter of it each way, whatever is reported). */
  private room(): TabRoom {
    const c = this.cutout;
    const right = c.rightFrom >= 0 ? this.roomWidth - c.rightFrom : 0;
    const bottom = c.bottomFrom >= 0 ? this.roomHeight - c.bottomFrom : 0;
    const across = (inset: number, length: number) => Math.min(Math.max(inset, 0), length / 4);
    return new TabRoom(this.roomWidth, this.roomHeight, across(c.left, this.roomWidth), across(c.top, this.roomHeight),
      across(right, this.roomWidth), across(bottom, this.roomHeight), TAB, TAB_OUT, TAB_MARGIN);
  }

  /** The tab's centre: where a finger holds it, else its place for the way the phone is turned. */
  private tabAt(): TabPoint {
    return this.held ? new TabPoint(this.heldX, this.heldY) :
      this.room().center(this.choices.tabPlace(this.landscape));
  }

  /** Let go: to the nearest edge, sliding, where it stays (kept for portrait and landscape each). */
  private letGo(): void {
    if (!this.held) {
      return;
    }
    const place = this.room().snap(this.heldX, this.heldY);
    animateTo({ duration: TAB_SLIDE_MS, curve: Curve.EaseOut }, () => {
      this.choices.placeTab(this.landscape, place);
      this.held = false;
    });
  }

  /**
   * The put-away rail: only a magpie tab half past an edge; a tap brings the rail back where it always is. A drag
   * (past the touch slop) moves the tab with the finger; let go, it slides to the nearest edge and keeps its place
   * along it (TabRoom.snap). The tab takes its touches whole: the picture's touch layer below never gets them, so
   * neither a tap nor a drag of it moves or clicks anything on the PC.
   */
  @Builder
  tab() {
    Stack() {
      Stack() {
        Image($r('app.media.magpie')).width(24).height(24)
      }
      .width(TAB)
      .height(TAB)
      .borderRadius(22)
      .backgroundColor(Q.alpha(Q.Night, 0.78))
      .border({ width: 1.5, color: Q.Gold, radius: 22 })
      .position({ x: this.tabAt().x - TAB / 2, y: this.tabAt().y - TAB / 2 })
      .visibility(this.roomWidth > 0 ? Visibility.Visible : Visibility.Hidden)
      .gesture(
        PanGesture({ fingers: 1, direction: PanDirection.All, distance: TAB_SLOP })
          .onActionStart(() => {
            const at = this.tabAt();
            this.grabX = at.x;
            this.grabY = at.y;
            this.heldX = at.x;
            this.heldY = at.y;
            this.held = true;
          })
          .onActionUpdate((event: GestureEvent) => {
            const at = this.room().clamp(this.grabX + event.offsetX, this.grabY + event.offsetY);
            this.heldX = at.x;
            this.heldY = at.y;
          })
          .onActionEnd(() => this.letGo())
          .onActionCancel(() => this.letGo())
      )
      .onClick(() => this.choices.hideRail(false))
    }
    .width('100%')
    .height('100%')
    .hitTestBehavior(HitTestMode.None)
    .onAreaChange((before: Area, now: Area) => {
      this.roomWidth = Number(now.width);
      this.roomHeight = Number(now.height);
    })
  }

  @Builder
  items() {
    RailItem({ label: Res.s('rail_controls'), on: this.panelOpen, magpie: true, onTap: () => this.onControls() })
    // In view only the keys go nowhere: those buttons are dimmed and do nothing.
    RailItem({
      label: Res.s('keyboard'), on: this.choices.keyboard, active: !this.choices.viewOnly, icon: Icons.Keyboard,
      onTap: () => {
        this.actions?.keyboard();
      }
    })
    RailItem({
      label: Res.s('rail_desktop'), active: !this.choices.viewOnly, icon: Icons.Desktop, onTap: () => {
        this.actions?.keys([Keys.WIN, 0x20]);
      }
    })
    RailItem({
      label: Res.s('rail_windows'), active: !this.choices.viewOnly, icon: Icons.Windows, onTap: () => {
        this.actions?.keys([Keys.WIN, Keys.TAB]);
      }
    })
    Stack() {
      IconView({ path: this.landscape ? Icons.ChevronRight : Icons.ChevronDown, color: Q.NightMuted, side: 20 })
    }
    .width(36)
    .height(36)
    .borderRadius(18)
    .onClick(() => this.choices.hideRail(true))
  }

  build() {
    if (this.choices.railHidden) {
      this.tab()
    } else if (this.landscape) {
      Column() {
        this.items()
      }
      .height('100%')
      .width(RAIL)
      .padding({ top: 10, bottom: 10 })
      .justifyContent(FlexAlign.SpaceEvenly)
      .backgroundColor(Q.alpha(Q.Night, 0.88))
    } else {
      Row() {
        this.items()
      }
      .width('100%')
      .height(BAR)
      .padding({ left: 8, right: 8 })
      .justifyContent(FlexAlign.SpaceEvenly)
      .backgroundColor(Q.alpha(Q.Night, 0.88))
    }
  }
}

/**
 * The control center: a panel left of the rail in landscape (at most 46% of the width), a sheet above the bar in
 * portrait (at most 60% of the height); its pages scroll.
 */
@Component
export struct ControlCenter {
  @ObjectLink choices: SessionChoices;
  @Prop landscape: boolean = false;
  @Prop page: ControlPage = ControlPage.Main;
  @Prop device: Device = new Device();
  @Prop connectedAt: number = 0;
  @StorageProp(K.figures) @Watch('onFigures') figures: Figures = new Figures();
  @StorageProp(K.superScreen) superState: SuperScreen = new SuperScreen();
  @StorageProp(K.screens) screens: Screens = new Screens();
  @StorageProp(K.decoderLimit) decoderLimit: number = 0;
  @StorageProp(K.session) session: SessionState = new SessionState();
  @StorageProp(K.syncClipboard) syncClipboard: boolean = true;
  @StorageProp(K.relayChoice) relayChoice: RelayChoice = new RelayChoice();
  @StorageProp(K.relays) relays: Array<RelayServer> = [];
  @StorageProp(K.decoding) decoding: Decoding = new Decoding();
  @StorageProp(K.windowWidth) windowWidth: number = 360;
  @StorageProp(K.windowHeight) windowHeight: number = 780;
  @State decodeMs: number = 0;
  actions: SessionActions | null = null;
  onPage: (page: ControlPage) => void = () => {
  };
  onGuide: () => void = () => {
  };
  onFiles: () => void = () => {
  };

  onFigures(): void {
    try {
      const d = JSON.parse(queqiao.decoding()) as Record<string, Object>;
      const ms: Object | undefined = d['decode_ms'];
      this.decodeMs = typeof ms === 'number' ? ms as number : 0;
    } catch (e) {
    }
  }

  private pageTitle(): string {
    switch (this.page) {
      case ControlPage.SuperScreen:
        return Res.s('super_screen');
      case ControlPage.Display:
        return Res.s('page_display');
      case ControlPage.Security:
        return Res.s('page_security');
      case ControlPage.More:
        return Res.s('page_more');
      case ControlPage.Shortcuts:
        return Res.s('page_shortcuts');
      default:
        return Res.s('page_network');
    }
  }

  private qualityName(): string {
    return Res.s(this.choices.quality === 'smooth' ? 'smooth' : (this.choices.quality === 'sharp' ? 'sharp' : 'balanced'));
  }

  build() {
    Scroll() {
      Column({ space: 14 }) {
        if (this.page !== ControlPage.Main) {
          Stack() {
            Text(this.pageTitle()).fontColor(Q.NightText).fontSize(16).fontWeight(FontWeight.Bold)
            Row() {
              Stack() {
                IconView({ path: Icons.ChevronLeft, color: Q.NightText, side: 22 })
              }
              .width(36)
              .height(36)
              .borderRadius(18)
              .onClick(() => this.onPage(parentPage(this.page)))
            }
            .width('100%')
          }
          .width('100%')
          .height(36)
        }
        if (this.page === ControlPage.Main) {
          this.mainPage()
        } else if (this.page === ControlPage.SuperScreen) {
          this.superScreenPage()
        } else if (this.page === ControlPage.Display) {
          this.displayPage()
        } else if (this.page === ControlPage.Security) {
          this.securityPage()
        } else if (this.page === ControlPage.More) {
          this.morePage()
        } else if (this.page === ControlPage.Shortcuts) {
          this.shortcutsPage()
        } else {
          this.networkPage()
        }
      }
      .padding(16)
      .alignItems(HorizontalAlign.Start)
    }
    .align(Alignment.Top)
    .width(this.landscape ? Math.min(400, this.windowWidth * 0.46) : '100%')
    .height(this.landscape ? '100%' : 'auto')
    .constraintSize({ maxHeight: this.landscape ? this.windowHeight : this.windowHeight * TOOLS_MAX_SHARE })
    .borderRadius({
      topLeft: 16, topRight: 16, bottomLeft: this.landscape ? 16 : 0, bottomRight: this.landscape ? 16 : 0
    })
    .backgroundColor(Q.Night)
    .scrollBar(BarState.Off)
    // Taps on the panel stay on it (the scrim behind closes it).
    .onClick(() => {
    })
  }

  @Builder
  mainPage() {
    // 1. Quick tiles.
    Scroll() {
      Row({ space: 10 }) {
        Tile({ icon: Icons.Power, label: Res.s('disconnect'), tint: Q.Danger, onTap: () => {
          this.actions?.disconnect();
        } })
        Tile({ icon: Icons.Rotate, label: Res.s(Turnings.label(this.choices.turning)),
          on: this.choices.turning !== Turning.Auto, onTap: () => {
            this.actions?.rotate();
          } })
        Tile({ icon: this.choices.phoneSound ? Icons.Sound : Icons.SoundOff, label: Res.s('tile_sound'),
          on: this.choices.phoneSound, onTap: () => {
            this.actions?.phoneSound();
          } })
        Tile({ icon: Icons.Eye, label: Res.s('tile_view_only'), on: this.choices.viewOnly, onTap: () => {
          this.actions?.viewOnly();
        } })
        Tile({ icon: Icons.Transfer, label: Res.s('tile_files'), onTap: () => this.onFiles() })
      }
    }
    .scrollable(ScrollDirection.Horizontal)
    .scrollBar(BarState.Off)
    .width('100%')

    // 2. The input mode.
    SectionTitle({ text: Res.s('input_title') })
    Segmented({
      labels: [Res.s('mode_touch'), Res.s('mode_mouse')],
      chosen: this.choices.mode === InputMode.Touch ? 0 : 1,
      onChoose: (index: number) => {
        this.actions?.mode(index === 0 ? InputMode.Touch : InputMode.Mouse);
      }
    })
    Row() {
      Text(Res.s(this.choices.mode === InputMode.Touch ? 'caption_touch' : 'caption_mouse'))
        .fontColor(Q.NightMuted).fontSize(12).layoutWeight(1)
      Text(Res.s('guide_open'))
        .fontColor(Q.Gold).fontSize(12).fontWeight(FontWeight.Bold)
        .padding({ left: 8, right: 8, top: 6, bottom: 6 })
        .onClick(() => this.onGuide())
    }
    .width('100%')

    // While that PC hides its pointer (games): movement instead of positions, and how much.
    SwitchRow({
      title: Res.s('game_mouse'), caption: Res.s('caption_game_mouse'), on: this.choices.gameMouse,
      onChange: (on: boolean) => this.choices.setGameMouse(on)
    })
    if (this.choices.gameMouse) {
      Text(Res.s('sensitivity')).fontColor(Q.NightText).fontSize(13)
      Segmented({
        labels: [Res.s('sensitivity_low'), Res.s('sensitivity_normal'), Res.s('sensitivity_high'),
          Res.s('sensitivity_max')],
        chosen: SENSITIVITIES.indexOf(this.choices.sensitivity),
        onChoose: (index: number) => this.choices.setSensitivity(SENSITIVITIES[index])
      })
    }

    // 3. The pages.
    Column() {
      PageRow({
        icon: Icons.Desktop, title: Res.s('super_screen'),
        summary: this.superState.on ? this.superState.width + '×' + this.superState.height : Res.s('summary_off'),
        onTap: () => this.onPage(ControlPage.SuperScreen)
      })
      PageRow({
        icon: Icons.Picture, title: Res.s('page_display'),
        summary: Res.f('summary_picture', this.qualityName(), this.choices.fps),
        onTap: () => this.onPage(ControlPage.Display)
      })
      PageRow({
        icon: Icons.Shield, title: Res.s('page_security'),
        summary: Res.s(this.choices.privacy ? 'summary_privacy_on' : 'summary_off'),
        onTap: () => this.onPage(ControlPage.Security)
      })
      PageRow({ icon: Icons.More, title: Res.s('page_more'), last: true, onTap: () => this.onPage(ControlPage.More) })
    }
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
    .clip(true)

    // 4. The PC's shortcuts.
    Column() {
      PageRow({
        icon: Icons.Keys, title: Res.s('page_shortcuts'), last: true,
        onTap: () => this.onPage(ControlPage.Shortcuts)
      })
    }
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
    .clip(true)
  }

  /** Super Screen: a switch (it asks first: the PC's monitors go dark), the size and scale while on, the PC's note. */
  @Builder
  superScreenPage() {
    SwitchRow({
      title: Res.s('super_screen'), caption: Res.s('caption_super'), on: this.superState.on,
      onChange: (on: boolean) => {
        if (!on) {
          this.actions?.superScreen(false);
          return;
        }
        Dialogs.confirm(Res.s('super_ask_title'), Res.s('super_ask_text'), Res.s('super_ask_yes'))
          .then((yes: boolean) => {
            if (yes) {
              this.actions?.superScreen(true);
            }
          });
      }
    })
    if (this.superState.on) {
      Text(Res.f('super_size', this.superState.width, this.superState.height)).fontColor(Q.NightText).fontSize(13)
      Text(Res.s('super_scale')).fontColor(Q.NightText).fontSize(13)
      Segmented({
        labels: SUPER_SCALES.map((s: number) => s + '%'),
        chosen: SUPER_SCALES.indexOf(this.choices.superScale > 0 ? this.choices.superScale :
          superScaleFor(this.superState.height)),
        onChoose: (index: number) => this.actions?.superScale(SUPER_SCALES[index], this.superState)
      })
    }
    if (this.superState.note.length > 0) {
      Text(this.superState.note).fontColor(Q.Gold).fontSize(12)
    }
  }

  @Builder
  displayPage() {
    SectionTitle({ text: Res.s('section_frame') })
    Text(Res.s('fps_label')).fontColor(Q.NightText).fontSize(13)
    // 90 and 120 where the phone's screen shows them; the PC sends at most what its own screen shows.
    Segmented({
      labels: frameRates(phoneRefresh()).map((r: number) => r.toString()),
      chosen: frameRates(phoneRefresh()).indexOf(this.choices.fps),
      onChoose: (index: number) => this.actions?.picture(frameRates(phoneRefresh())[index], this.choices.quality)
    })
    Text(Res.s('quality_label')).fontColor(Q.NightText).fontSize(13)
    Segmented({
      labels: [Res.s('smooth'), Res.s('balanced'), Res.s('sharp')],
      chosen: ['smooth', 'balanced', 'sharp'].indexOf(this.choices.quality),
      onChoose: (index: number) => this.actions?.picture(this.choices.fps, ['smooth', 'balanced', 'sharp'][index])
    })
    Text(Res.s(this.choices.quality === 'smooth' ? 'caption_smooth' :
      (this.choices.quality === 'sharp' ? 'caption_sharp' : 'caption_balanced')))
      .fontColor(Q.NightMuted).fontSize(12)
    Text(Res.s('bitrate_label')).fontColor(Q.NightText).fontSize(13)
    Segmented({
      labels: BITRATE_CAPS.map((k: number) => k === 0 ? Res.s('bitrate_preset') : (k / 1000) + 'M'),
      chosen: BITRATE_CAPS.indexOf(this.choices.maxBitrate),
      onChoose: (index: number) => this.actions?.maxBitrate(BITRATE_CAPS[index])
    })
    if (Math.round(this.figures.mbps * 60 / 8) > 0) {
      Text(Res.f('data_now', Math.round(this.figures.mbps * 60 / 8))).fontColor(Q.NightMuted).fontSize(12)
    }
    // The phone's decoder holds the picture to fewer lines (the core asked the PC for that).
    if (this.decoderLimit > 0) {
      Text(Res.f('decoder_limit_note', this.decoderLimit)).fontColor(Q.NightMuted).fontSize(12)
    }
    SectionTitle({ text: Res.s('screens_label') })
    Text(Res.s('resolution_label')).fontColor(Q.NightText).fontSize(13)
    Segmented({
      labels: [Res.s('res_own'), '1080p', '720p'],
      chosen: [0, 1080, 720].indexOf(this.choices.resolution),
      onChoose: (index: number) => this.actions?.resolution([0, 1080, 720][index])
    })
    if (this.screens.count > 1) {
      Column() {
        ForEach(this.screenNumbers(), (n: number) => {
            Row() {
              Circle()
                .width(18)
                .height(18)
                .fill(this.screens.current === n ? Q.Gold : Color.Transparent)
                .stroke(this.screens.current === n ? Q.Gold : Q.NightMuted)
                .strokeWidth(2)
              Text(Res.f('screen_n', n + 1)).fontColor(Q.NightText).fontSize(15).margin({ left: 12 })
            }
            .width('100%')
            .padding({ left: 14, right: 14, top: 12, bottom: 12 })
            .onClick(() => this.actions?.screen(n))
          }, (n: number) => n.toString())
      }
      .borderRadius(12)
      .backgroundColor(Q.NightChip)
    }
  }

  private screenNumbers(): Array<number> {
    const out: Array<number> = [];
    for (let i = 0; i < this.screens.count; i++) {
      out.push(i);
    }
    return out;
  }

  @Builder
  securityPage() {
    SwitchRow({
      title: Res.s('sync_clipboard'), caption: Res.s('caption_sync_clipboard_ohos'), on: this.syncClipboard,
      onChange: (on: boolean) => Engine.get().setSyncClipboard(on)
    })
    SwitchRow({
      title: Res.s('privacy_screen'), caption: Res.s('caption_privacy'), on: this.choices.privacy,
      onChange: (on: boolean) => this.actions?.privacy(on)
    })
    SwitchRow({
      title: Res.s('mute_pc_speakers'), caption: Res.s('caption_mute'), on: this.choices.pcMuted,
      onChange: (on: boolean) => this.actions?.mutePc(on)
    })
    // Only while muted: it says what happens to that mute when the session ends.
    if (this.choices.pcMuted) {
      SwitchRow({
        title: Res.s('restore_pc_sound'), caption: Res.s('caption_restore_pc_sound'), on: this.choices.restorePcSound,
        onChange: (on: boolean) => this.actions?.restorePcSound(on)
      })
    }
    ActionRow({ icon: Icons.Lock, title: Res.s('lock_now'), onTap: () => this.actions?.lock() })
  }

  @Builder
  morePage() {
    // The phone's clipboard to the PC: HarmonyOS lets an app read it only from the system's paste button.
    Row() {
      IconView({ path: Icons.Clipboard, color: Q.Gold, side: 22 })
      Column() {
        Text(Res.s('paste_to_pc')).fontColor(Q.NightText).fontSize(15)
        Text(Res.s('caption_paste_to_pc')).fontColor(Q.NightMuted).fontSize(12)
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)
      .margin({ left: 12, right: 8 })

      PasteButton({ icon: PasteIconStyle.LINES, text: PasteDescription.PASTE, buttonType: ButtonType.Capsule })
        .backgroundColor(Q.Gold)
        .fontColor(Q.OnGold)
        .iconColor(Q.OnGold)
        .onClick((event: ClickEvent, result: PasteButtonOnClickResult) => {
          if (result === PasteButtonOnClickResult.SUCCESS) {
            Engine.get().pasteToPc().then((sent: boolean) => {
              Engine.toast(Res.s(sent ? 'clipboard_sent' : 'clipboard_empty'));
            });
          }
        })
    }
    .width('100%')
    .padding(14)
    .borderRadius(12)
    .backgroundColor(Q.NightChip)

    Column() {
      PageRow({
        icon: Icons.Network, title: Res.s('page_network'),
        summary: this.figures.rttMs === null ? '' : Math.round(this.figures.rttMs as number) + ' ms',
        dot: delayColor(this.figures.rttMs), last: true,
        onTap: () => this.onPage(ControlPage.Network)
      })
    }
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
    .clip(true)

    ActionRow({ icon: Icons.Guide, title: Res.s('guide_open'), onTap: () => this.onGuide() })
  }

  @Builder
  shortcutsPage() {
    ActionRow({ icon: Icons.Keys, title: Res.s('send_cad'), onTap: () => this.actions?.ctrlAltDel() })
    ForEach(this.shortcutRows(), (row: Array<Shortcut>) => {
      Row({ space: 8 }) {
        ForEach(row, (shortcut: Shortcut) => {
          Text(shortcut.label)
            .fontColor(Q.NightText)
            .fontSize(13)
            .maxLines(1)
            .textAlign(TextAlign.Center)
            .height(42)
            .layoutWeight(1)
            .borderRadius(10)
            .backgroundColor(Q.NightChip)
            .onClick(() => this.actions?.keys(shortcut.codes))
        }, (shortcut: Shortcut) => shortcut.label)
        ForEach(this.fillers(row), (n: number) => {
          Blank().layoutWeight(1)
        }, (n: number) => 'filler' + n)
      }
      .width('100%')
    }, (row: Array<Shortcut>) => row.map((s: Shortcut) => s.label).join(' ') + this.landscape)
  }

  private shortcutRows(): Array<Array<Shortcut>> {
    const perRow = this.landscape ? 4 : 3;
    const rows: Array<Array<Shortcut>> = [];
    for (let i = 0; i < SHORTCUTS.length; i += perRow) {
      rows.push(SHORTCUTS.slice(i, i + perRow));
    }
    return rows;
  }

  private fillers(row: Array<Shortcut>): Array<number> {
    const out: Array<number> = [];
    for (let i = row.length; i < (this.landscape ? 4 : 3); i++) {
      out.push(i);
    }
    return out;
  }

  private connectedFor(): string {
    if (this.connectedAt <= 0) {
      return '—';
    }
    const seconds = Math.max(0, Math.floor((Date.now() - this.connectedAt) / 1000));
    const two = (n: number) => (n < 10 ? '0' : '') + n;
    if (seconds >= 3600) {
      return Math.floor(seconds / 3600) + ':' + two(Math.floor(seconds / 60) % 60) + ':' + two(seconds % 60);
    }
    return Math.floor(seconds / 60) + ':' + two(seconds % 60);
  }

  private networkRows(): Array<NetRow> {
    const chinese = Res.chinese();
    const place = chinese ? this.session.relayZh : this.session.relay;
    const relayed = this.figures.relayed || this.session.relayed;
    const delay = frameDelayMs(this.figures, this.decodeMs);
    const rows: Array<NetRow> = [
      NetRow.of('net_path', !relayed ? Res.s('net_direct') :
        (place.length > 0 ? Res.f('net_relayed', place) : Res.s('net_relayed_plain'))),
      NetRow.of('net_rtt', this.figures.rttMs === null ? '—' : Math.round(this.figures.rttMs as number) + ' ms'),
      NetRow.of('net_fps', Math.round(this.figures.fps) + ' fps'),
      NetRow.of('net_rate', this.figures.mbps.toFixed(1) + ' Mbit/s'),
      NetRow.of('net_loss', this.figures.lossPercent === null ? '—' : (this.figures.lossPercent as number).toFixed(1) +
        ' %'),
      NetRow.of('net_frame_delay', delay === null ? '—' : Math.round(delay) + ' ms'),
      NetRow.of('net_data_used', this.figures.mbTotal.toFixed(1) + ' MB'),
      NetRow.of('net_picture', this.decoding.codec.length > 0 ?
        this.decoding.codec + ' ' + this.decoding.width + '×' + this.decoding.height : '—'),
      NetRow.of('net_decoder', this.decoding.decoder.length > 0 ?
        this.decoding.decoder + ' ' + Res.s(this.decoding.software ? 'decoder_software' : 'decoder_hardware') : '—'),
      NetRow.of('net_connected', this.connectedFor()),
      NetRow.of('net_pc', this.device.name)
    ];
    return rows;
  }

  @Builder
  networkPage() {
    Column() {
      ForEach(this.networkRows(), (row: NetRow) => {
        Row() {
          Text(Res.s(row.label)).fontColor(Q.NightMuted).fontSize(13).width(112)
          Text(row.value).fontColor(Q.NightText).fontSize(13).layoutWeight(1)
        }
        .width('100%')
        .alignItems(VerticalAlign.Top)
        .padding({ top: 7, bottom: 7 })
      }, (row: NetRow) => row.label + row.value)
    }
    .padding({ left: 14, right: 14, top: 6, bottom: 6 })
    .borderRadius(12)
    .backgroundColor(Q.NightChip)

    SwitchRow({
      title: Res.s('net_overlay'), on: this.choices.showFigures,
      onChange: (on: boolean) => this.choices.figuresOnPicture(on)
    })
    this.relaySection()
  }

  private relayOptions(): Array<RelayOption> {
    const chinese = Res.chinese();
    const options: Array<RelayOption> = [RelayOption.of('', Res.s('relay_auto'))];
    for (const relay of this.relays) {
      const place = chinese ? relay.placeZh : relay.place;
      options.push(RelayOption.of(relay.name, place.length > 0 ? place : relay.name));
    }
    // A chosen one the account no longer offers, to leave it.
    const server = this.relayChoice.server;
    if (server.length > 0 && this.relays.filter((r: RelayServer) => r.name === server).length === 0) {
      options.push(RelayOption.of(server, server));
    }
    return options;
  }

  /**
   * How sessions reach the PC, as the desktop viewer's Network group: always through a relay server, and which relay
   * server first. Kept for the next sessions; this one reconnects with it at once (the core's note says so).
   */
  @Builder
  relaySection() {
    SectionTitle({ text: Res.s('relay_title') })
    SwitchRow({
      title: Res.s('relay_always'), caption: Res.s('relay_always_caption'), on: this.relayChoice.always,
      onChange: (on: boolean) => Engine.get().chooseRelay(RelayChoice.of(on, this.relayChoice.server))
    })
    Column() {
      ForEach(this.relayOptions(), (option: RelayOption, index: number) => {
        ChoiceRow({
          label: option.label, chosen: this.relayChoice.server === option.name,
          last: index === this.relayOptions().length - 1,
          onTap: () => Engine.get().chooseRelay(RelayChoice.of(this.relayChoice.always, option.name))
        })
      }, (option: RelayOption) => option.name + ':' + (this.relayChoice.server === option.name))
    }
    .borderRadius(12)
    .backgroundColor(Q.NightChip)
    .clip(true)

    if (this.relays.length === 0) {
      Text(Res.s('relay_none')).fontColor(Q.NightMuted).fontSize(12)
    }
  }
}

class NetRow {
  label: string = '';
  value: string = '';

  static of(label: string, value: string): NetRow {
    const row = new NetRow();
    row.label = label;
    row.value = value;
    return row;
  }
}

class RelayOption {
  name: string = '';
  label: string = '';

  static of(name: string, label: string): RelayOption {
    const option = new RelayOption();
    option.name = name;
    option.label = label;
    return option;
  }
}

class Shortcut {
  label: string = '';
  codes: Array<number> = [];

  static of(label: string, codes: Array<number>): Shortcut {
    const s = new Shortcut();
    s.label = label;
    s.codes = codes;
    return s;
  }
}

const SHORTCUTS: Array<Shortcut> = [
  Shortcut.of('Esc', [Keys.ESC]), Shortcut.of('Tab', [Keys.TAB]), Shortcut.of('Win', [Keys.WIN]),
  Shortcut.of('Ctrl+C', [Keys.CTRL, 0x2E]), Shortcut.of('Ctrl+V', [Keys.CTRL, 0x2F]),
  Shortcut.of('Ctrl+Z', [Keys.CTRL, 0x2C]), Shortcut.of('Alt+Tab', [Keys.ALT, Keys.TAB]),
  Shortcut.of('Alt+F4', [Keys.ALT, Keys.F[3]]), Shortcut.of('Win+D', [Keys.WIN, 0x20]),
  Shortcut.of('Win+Tab', [Keys.WIN, Keys.TAB]), Shortcut.of('←', [Keys.LEFT]), Shortcut.of('↑', [Keys.UP]),
  Shortcut.of('↓', [Keys.DOWN]), Shortcut.of('→', [Keys.RIGHT]), Shortcut.of('Del', [Keys.DELETE]),
  Shortcut.of('F5', [Keys.F[4]])
];

/** The figures in the picture's corner ("42 ms · 60 fps · 3.1 Mbit/s", and the loss), when chosen. */
@Component
export struct FiguresOnPicture {
  @StorageProp(K.figures) figures: Figures = new Figures();

  private line(): string {
    const f = this.figures;
    const delay = f.rttMs === null ? '' : Math.round(f.rttMs as number) + ' ms · ';
    const loss = f.lossPercent !== null && (f.lossPercent as number) >= 0.1 ?
      ' · ' + (f.lossPercent as number).toFixed(1) + ' % loss' : '';
    return delay + Math.round(f.fps) + ' fps · ' + f.mbps.toFixed(1) + ' Mbit/s' + loss;
  }

  build() {
    Text(this.line())
      .fontColor(Q.NightText)
      .fontSize(11)
      .padding({ left: 8, right: 8, top: 4, bottom: 4 })
      .borderRadius(8)
      .backgroundColor(Q.alpha(Q.Night, 0.7))
      .margin(8)
  }
}

/** The gestures, two steps, over a dimmed screen: by itself once, then from the control center. */
@Component
export struct GestureGuide {
  @State step: number = 0;
  onDone: () => void = () => {
  };

  build() {
    Stack() {
      Column({ space: 10 }) {
        Row() {
          Image($r('app.media.magpie')).width(26).height(26)
          Text(Res.s(this.step === 0 ? 'guide_touch_title' : 'guide_more_title'))
            .fontColor(Q.Gold).fontSize(17).fontWeight(FontWeight.Bold).margin({ left: 10 })
        }

        ForEach(this.step === 0 ? ['guide_tap', 'guide_hold', 'guide_drag', 'guide_two_tap'] :
          ['guide_two_fingers', 'guide_zoomed', 'guide_mouse'], (line: string) => {
          Row() {
            Circle().width(6).height(6).fill(Q.Gold).margin({ top: 7 })
            Text(Res.s(line)).fontColor(Q.NightText).fontSize(14).margin({ left: 10 }).layoutWeight(1)
          }
          .alignItems(VerticalAlign.Top)
          .width('100%')
        }, (line: string) => line)

        Row() {
          ForEach([0, 1], (i: number) => {
            Row()
              .width(i === this.step ? 16 : 6)
              .height(6)
              .borderRadius(3)
              .backgroundColor(i === this.step ? Q.Gold : Q.NightMuted)
              .margin({ right: 6 })
          }, (i: number) => i + ':' + this.step)
          Blank()
          GoldButton({
            text: Res.s(this.step === 0 ? 'guide_next' : 'guide_done'), fill: false,
            onTap: () => {
              if (this.step === 0) {
                this.step = 1;
              } else {
                this.onDone();
              }
            }
          })
        }
        .width('100%')
      }
      .alignItems(HorizontalAlign.Start)
      .constraintSize({ maxWidth: 420 })
      .padding(20)
      .borderRadius(16)
      .backgroundColor(Q.Night)
      .border({ width: 1, color: Q.alpha(Q.Gold, 0.5), radius: 16 })
      .margin(24)
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.alpha(Q.Black, 0.72))
    .onClick(() => {
    })
  }
}
