import queqiao from 'libqueqiao.so';
import { Res } from '../common/Res';
import { Q } from '../common/Theme';
import { GoldButton } from '../common/Widgets';
import {
  ControlPage, HIGH_DATA_AGAIN_MS, HIGH_DATA_MBPS, HIGH_DATA_MS, InputMode, SessionChoices, Turnings
} from '../model/Choices';
import { Engine } from '../model/Engine';
import { Device, Figures, K, Note, RemotePointer, SessionState, VideoSize } from '../model/Models';
import { Box } from '../model/PictureLayout';
import { SessionInput } from '../model/SessionInput';
import { AppWindow } from './AppWindow';
import { Back } from './Back';
import { ControlCenter, FiguresOnPicture, GestureGuide, QuickRail, SessionActions } from './Controls';
import { askTakeOver } from './DevicesView';
import { Dialogs } from './Dialogs';
import { FilesView } from './FilesView';
import { window } from '@kit.ArkUI';

/** A PC pointer's pixel drawn this many vp (a 32-pixel pointer about 19 vp). */
const POINTER_VP_PER_PIXEL = 0.6;
/** A PC notice stays this long over the picture, or until tapped. */
const NOTICE_MS = 10000;

/**
 * The XComponent's surface for the decoder: the native module renders the PC's picture straight onto it from the
 * moment it is made until it goes (the app's window going away, the session's end).
 */
class PictureSurface extends XComponentController {
  onSurfaceCreated(surfaceId: string): void {
    queqiao.pictureStart(surfaceId);
  }

  onSurfaceChanged(surfaceId: string, rect: SurfaceRect): void {
    // A new size only (zoom, the phone turned): the decoder goes on.
  }

  onSurfaceDestroyed(surfaceId: string): void {
    queqiao.pictureStop();
  }
}

/**
 * A session (the Android app's SessionScreen and SessionView): the PC's picture fitted into the screen (zoomed and moved
 * with two fingers), the touches and typing turned into its mouse and keys (SessionInput), the quick rail and the
 * control center, the files screen, the PC's password when it is locked, and the stages before the picture.
 */
@Component
export struct SessionView {
  @StorageProp(K.session) @Watch('onSession') state: SessionState = new SessionState();
  @StorageProp(K.sessionDevice) device: Device = new Device();
  @StorageProp(K.videoSize) @Watch('onVideoSize') videoSize: VideoSize = new VideoSize();
  @StorageProp(K.pointer) pointer: RemotePointer = new RemotePointer();
  @StorageProp(K.pointerVisible) @Watch('onPointerVisible') pointerVisible: boolean = true;
  @StorageProp(K.figures) @Watch('onFigures') figures: Figures = new Figures();
  @StorageProp(K.metered) metered: boolean = false;
  @StorageProp(K.pcNotice) @Watch('onNotice') pcNotice: Note = new Note();
  @StorageProp(K.landscape) landscape: boolean = false;
  @StorageProp(K.foreground) @Watch('onForeground') foreground: boolean = true;
  @State @Watch('onChoices') choices: SessionChoices = new SessionChoices(getContext(this));
  /** Where the picture is (the XComponent), in vp of the session view. */
  @State picture: Box = Box.of(0, 0, 0, 0);
  /** Where the pointer is drawn in mouse mode (vp), and whether it is. */
  @State pointerX: number = 0;
  @State pointerY: number = 0;
  @State pointerShown: boolean = false;
  @State panel: boolean = false;
  @State page: ControlPage = ControlPage.Main;
  @State guide: boolean = false;
  @State files: boolean = false;
  /** When the picture first came (for the Network page's time connected). */
  @State connectedAt: number = 0;
  @State notice: string = '';
  @State password: string = '';
  private surface: PictureSurface = new PictureSurface();
  private input: SessionInput = new SessionInput(Engine.get(), this.choices);
  private actions: SessionActions = new SessionActions(this.choices, this.input);
  private dataTold: boolean = false;
  private highSince: number = 0;
  private highAskedAt: number = 0;
  private highNever: boolean = false;
  private highAsking: boolean = false;
  private takeOverAsked: boolean = false;
  private noticeTimer: number = -1;

  aboutToAppear(): void {
    // This PC's own picture choices, Super Screen and zoom (kept for each PC).
    this.choices.forPc(this.device.id);
    this.input.onLayout = () => this.placePicture();
    this.input.onZoomed = (zoom: number, cx: number, cy: number) => this.choices.zoomed(zoom, cx, cy);
    this.input.onPointer = () => this.placePointer();
    this.input.onKeyboardHidden = () => {
      this.choices.keyboard = false;
    };
    // The phone stays awake, its bars hidden, turning as chosen; the PC's sound plays.
    AppWindow.keepScreenOn(true);
    AppWindow.immersive(true);
    AppWindow.orientation(Turnings.orientation(this.choices.turning));
    queqiao.audioStart();
    queqiao.audioMute(!this.choices.phoneSound);
    // Back: the guide away, a page back to the control center's main page, the control center closed or opened.
    Back.push('session', () => {
      if (this.guide) {
        this.guide = false;
        this.choices.guideDone();
      } else if (this.panel && this.page !== ControlPage.Main) {
        this.page = ControlPage.Main;
      } else {
        this.panel = !this.panel;
      }
      return true;
    });
  }

  aboutToDisappear(): void {
    Back.remove('session');
    this.input.release();
    queqiao.audioStop();
    queqiao.pictureStop();
    AppWindow.keepScreenOn(false);
    AppWindow.immersive(false);
    // The device list turns as the phone's own setting says again.
    AppWindow.orientation(window.Orientation.AUTO_ROTATION_RESTRICTED);
  }

  // What the engine says.

  onSession(): void {
    if (this.state.stage === 'picture' && this.connectedAt === 0) {
      this.connectedAt = Date.now();
      // The picture's choices kept from the last sessions go to the PC now.
      this.actions.sendKept();
      // The gestures, once: the first session with a picture.
      if (!this.choices.guideSeen) {
        this.guide = true;
      }
    }
    // Mobile data: said once when the picture comes.
    if (this.metered && this.state.stage === 'picture' && !this.dataTold) {
      this.dataTold = true;
      Engine.toast(Res.s('mobile_data_toast'));
    }
    // Another device of the account has it: asked whether to take control (Cancel: it keeps it).
    if (this.state.stage === 'busy' && this.state.mayTakeOver && !this.takeOverAsked) {
      this.takeOverAsked = true;
      askTakeOver(this.state.controller).then((yes: boolean) => {
        if (yes) {
          Engine.get().connect(this.device, true);
        } else {
          Engine.get().disconnect();
        }
      });
    }
  }

  /** Mouse mode chosen (or left): the pointer drawn (or not) at once. */
  onChoices(): void {
    this.placePointer();
  }

  onVideoSize(): void {
    this.input.pictureSize(this.videoSize.width, this.videoSize.height);
    this.placePicture();
  }

  onPointerVisible(): void {
    this.input.pointerHidden = !this.pointerVisible;
    this.placePointer();
  }

  /** On mobile data, a picture that uses a lot of it asks once whether to lower the quality. */
  onFigures(): void {
    const now = Date.now();
    const mayAsk = !this.highNever && !this.highAsking &&
      (this.highAskedAt === 0 || now - this.highAskedAt >= HIGH_DATA_AGAIN_MS);
    if (this.metered && mayAsk && this.figures.mbps >= HIGH_DATA_MBPS) {
      if (this.highSince === 0) {
        this.highSince = now;
      } else if (now - this.highSince >= HIGH_DATA_MS) {
        this.highAskedAt = now;
        this.askHighData();
      }
    } else {
      this.highSince = 0;
    }
  }

  private askHighData(): void {
    this.highAsking = true;
    const perMinute = Math.trunc(this.figures.mbps * 60 / 8);
    Dialogs.choose(Res.s('high_data_title'), Res.f('high_data_text', this.figures.mbps, perMinute),
      [Res.s('high_data_never'), Res.s('high_data_ok'), Res.s('high_data_adjust')]).then((answer: number) => {
      this.highAsking = false;
      if (answer === 0) {
        this.highNever = true;
      } else if (answer === 2) {
        this.panel = true;
        this.page = ControlPage.Display;
      }
    });
  }

  /** A notice from the PC over the top of the picture, whole: it stays 10 s, or until tapped. */
  onNotice(): void {
    if (this.pcNotice.text.length === 0) {
      return;
    }
    this.notice = this.pcNotice.text;
    if (this.noticeTimer !== -1) {
      clearTimeout(this.noticeTimer);
    }
    this.noticeTimer = setTimeout(() => {
      this.notice = '';
      this.noticeTimer = -1;
    }, NOTICE_MS);
  }

  /**
   * The app leaving the phone's screen (another app, the home screen, the screen off) pauses the session: the PC makes
   * no pictures and sends no sound until the app is back; then a keyframe at once.
   */
  onForeground(): void {
    Engine.get().pause(!this.foreground, this.choices.phoneSound);
  }

  // The picture's place.

  private placePicture(): void {
    this.input.layout.clampPan();
    this.picture = this.input.layout.shown();
    this.placePointer();
  }

  private placePointer(): void {
    const s = this.input.layout.shown();
    this.pointerX = s.left + this.input.pointerX * s.width;
    this.pointerY = s.top + this.input.pointerY * s.height;
    this.pointerShown = (this.choices.mode === InputMode.Mouse || this.input.mouseInUse) && !this.input.pointerHidden;
  }

  private stageText(): string {
    switch (this.state.stage) {
      case 'failed':
        return this.state.noRelay ? Res.s('no_relay_failed') : Res.f('session_failed', this.state.message);
      case 'busy':
        return this.state.controller.length === 0 ? Res.f('busy_helper', this.device.name) :
          Res.f('busy_controller', this.state.controller, this.device.name);
      case 'connected':
        return Res.s('session_waiting');
      default:
        return Res.f('session_connecting', this.device.name);
    }
  }

  private stopped(): boolean {
    return this.state.stage === 'failed' || this.state.stage === 'busy';
  }

  build() {
    Stack({ alignContent: Alignment.TopStart }) {
      // The picture: the decoder draws onto this surface, placed where the picture is (fitted, zoomed, moved).
      XComponent({ id: 'queqiao_picture', type: XComponentType.SURFACE, controller: this.surface })
        .position({ x: this.picture.left, y: this.picture.top })
        .width(this.picture.width)
        .height(this.picture.height)
        .hitTestBehavior(HitTestMode.None)

      // The touches, a mouse and a keyboard attached to the phone; the pointer drawn in mouse mode.
      Stack({ alignContent: Alignment.TopStart }) {
        if (this.pointerShown) {
          if (this.pointer.pixels !== null) {
            Image(this.pointer.pixels)
              .width(this.pointer.width * POINTER_VP_PER_PIXEL)
              .height(this.pointer.height * POINTER_VP_PER_PIXEL)
              .position({
                x: this.pointerX - this.pointer.hotX * POINTER_VP_PER_PIXEL,
                y: this.pointerY - this.pointer.hotY * POINTER_VP_PER_PIXEL
              })
              .interpolation(ImageInterpolation.Medium)
          } else {
            Path()
              .commands(`M${vp2px(this.pointerX)} ${vp2px(this.pointerY)} l0 ${vp2px(18)} l${vp2px(4.5)} ${vp2px(-4)} ` +
                `l${vp2px(3.5)} ${vp2px(7)} l${vp2px(2.5)} ${vp2px(-1)} l${vp2px(-3.3)} ${vp2px(-7)} ` +
                `l${vp2px(5.8)} 0 Z`)
              .fill(Q.White)
              .stroke(Q.Black)
              .strokeWidth(1.5)
              .width('100%')
              .height('100%')
          }
        }
      }
      .width('100%')
      .height('100%')
      .focusable(true)
      .defaultFocus(true)
      .onTouch((event: TouchEvent) => {
        this.input.touch(event);
      })
      .onMouse((event: MouseEvent) => {
        event.stopPropagation();
        this.input.mouse(event);
      })
      .onKeyEvent((event: KeyEvent) => {
        if (this.input.keyEvent(event)) {
          event.stopPropagation();
        }
      })

      if (this.state.stage !== 'picture') {
        Column() {
          if (!this.stopped()) {
            LoadingProgress().color(Q.Gold).width(40).height(40)
          }
          Text(this.stageText()).fontColor(Q.NightText).fontSize(15).textAlign(TextAlign.Center).margin({ top: 12 })
          if (this.stopped()) {
            // "Always through a relay server" and no relay could carry it: the direct way, this once, at the
            // person's click (the switch stays on for the next sessions).
            if (this.state.stage === 'failed' && this.state.noRelay) {
              Column() {
                GoldButton({ text: Res.s('connect_direct_once'), fill: false, onTap: () => {
                  Engine.get().connect(this.device, false, true);
                } })
              }
              .margin({ top: 12 })
            }
            Column() {
              GoldButton({ text: Res.s('back'), fill: false, onTap: () => Engine.get().disconnect() })
            }
            .margin({ top: 12 })
          }
        }
        .width('100%')
        .height('100%')
        .padding(24)
        .justifyContent(FlexAlign.Center)
        .hitTestBehavior(HitTestMode.None)
      }

      if (this.notice.length > 0) {
        Row() {
          Text(this.notice)
            .fontColor(Q.NightText)
            .fontSize(14)
            .padding({ left: 14, right: 14, top: 10, bottom: 10 })
            .borderRadius(12)
            .backgroundColor(Q.alpha(Q.Night, 0.92))
            .constraintSize({ maxWidth: 520 })
            .onClick(() => {
              this.notice = '';
            })
        }
        .width('100%')
        .padding({ top: 12, left: 16, right: 16 })
        .justifyContent(FlexAlign.Center)
        .hitTestBehavior(HitTestMode.None)
      }

      if (this.choices.showFigures && this.state.stage === 'picture') {
        Row() {
          FiguresOnPicture()
        }
        .hitTestBehavior(HitTestMode.None)
      }

      if (this.panel) {
        // A tap on the picture beside the control center closes it.
        Column()
          .width('100%')
          .height('100%')
          .onClick(() => {
            this.panel = false;
          })
        Column() {
          ControlCenter({
            choices: this.choices, landscape: this.landscape, page: this.page, device: this.device,
            connectedAt: this.connectedAt, actions: this.actions,
            onPage: (page: ControlPage) => {
              if (page === ControlPage.Network) {
                Engine.get().askRelays();
              }
              this.page = page;
            },
            onGuide: () => {
              this.panel = false;
              this.guide = true;
            },
            onFiles: () => {
              this.panel = false;
              this.files = true;
            }
          })
        }
        .width('100%')
        .height('100%')
        .padding({
          right: this.landscape ? 76 : 0, top: this.landscape ? 8 : 0,
          bottom: this.landscape ? 8 : (this.choices.railHidden ? 0 : 64)
        })
        .alignItems(this.landscape ? HorizontalAlign.End : HorizontalAlign.Center)
        .justifyContent(this.landscape ? FlexAlign.Center : FlexAlign.End)
        .hitTestBehavior(HitTestMode.None)
      }

      // The quick rail: the right edge in landscape, the bottom in portrait.
      Column() {
        QuickRail({
          choices: this.choices, landscape: this.landscape, panelOpen: this.panel, actions: this.actions,
          onControls: () => {
            this.panel = !this.panel;
            this.page = ControlPage.Main;
          }
        })
      }
      .width('100%')
      .height('100%')
      .alignItems(this.landscape ? HorizontalAlign.End : HorizontalAlign.Center)
      .justifyContent(this.landscape ? FlexAlign.Center : FlexAlign.End)
      .hitTestBehavior(HitTestMode.None)

      if (this.guide) {
        GestureGuide({
          onDone: () => {
            this.guide = false;
            this.choices.guideDone();
          }
        })
      }

      if (this.files && this.state.stage === 'picture') {
        FilesView({
          deviceName: this.device.name, onClose: () => {
            this.files = false;
          }
        })
      }

      if (this.state.passwordNeeded) {
        this.passwordDialog()
      }
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.Black)
    .onAreaChange((before: Area, now: Area) => {
      this.input.layout.viewWidth = Number(now.width);
      this.input.layout.viewHeight = Number(now.height);
      this.input.zoomWhenSized();
      this.placePicture();
    })
  }

  /** The PC is locked or signed out: its Windows password, as on the desktop. */
  @Builder
  passwordDialog() {
    Stack() {
      Column({ space: 12 }) {
        Text(Res.s('pc_password_title')).fontColor(Q.Text).fontSize(18).fontWeight(FontWeight.Bold).width('100%')
        Text(Res.s('pc_password_text')).fontColor(Q.Secondary).fontSize(14).width('100%')
        TextInput({ text: this.password })
          .type(InputType.Password)
          .height(46)
          .onChange((value: string) => {
            this.password = value;
          })
        Row({ space: 8 }) {
          Button(Res.s('disconnect'))
            .type(ButtonType.Normal)
            .borderRadius(8)
            .backgroundColor(Q.Card)
            .fontColor(Q.Accent)
            .onClick(() => Engine.get().disconnect())
          Button(Res.s('unlock'))
            .type(ButtonType.Normal)
            .borderRadius(8)
            .backgroundColor(Q.Gold)
            .fontColor(Q.OnGold)
            .onClick(() => {
              Engine.get().password(this.password);
              this.password = '';
            })
        }
        .width('100%')
        .justifyContent(FlexAlign.End)
      }
      .padding(20)
      .borderRadius(16)
      .backgroundColor(Q.White)
      .constraintSize({ maxWidth: 420 })
      .margin(24)
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Q.alpha(Q.Black, 0.5))
  }
}
