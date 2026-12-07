import { common, wantAgent, WantAgent } from '@kit.AbilityKit';
import { backgroundTaskManager } from '@kit.BackgroundTasksKit';
import { pasteboard, deviceInfo } from '@kit.BasicServicesKit';
import { preferences } from '@kit.ArkData';
import { connection } from '@kit.NetworkKit';
import { image } from '@kit.ImageKit';
import { promptAction } from '@kit.ArkUI';
import { fileIo as fs } from '@kit.CoreFileKit';
import { util } from '@kit.ArkTS';
import queqiao from 'libqueqiao.so';
import { Fields, Json } from '../common/Json';
import { Res } from '../common/Res';
import {
  Decoding, Device, Figures, K, Note, RelayChoice, RelayServer, RemoteListing, RemotePointer, AppScreen, Screens,
  SessionState, SuperScreen, TransferJob, VideoSize
} from './Models';

const SYNC_CLIPBOARD = 'sync_clipboard';
const RELAY_ALWAYS = 'relay_always';
const RELAY_SERVER = 'relay_server';
/** The PC of the session going on now (its id), kept while it lasts (Engine.leftSession). */
const LIVE_SESSION = 'live_session';

/**
 * Of `devices`, the one whose session the app's last run left behind (`left`, its id) if its card still says this
 * phone (`ownId`) controls it; null otherwise (that PC ended it already, or another device controls it now). A device is
 * named by the account server's name for it, the same in the list and as a PC's controller.
 */
export function leftBehind(left: string, ownId: string, devices: Array<Device>): Device | null {
  const own = devices.find((d: Device) => d.id === ownId);
  if (own === undefined) {
    return null;
  }
  const device = devices.find((d: Device) => d.id === left && d.id !== ownId && d.controlledBy.length > 0 &&
    d.controlledBy === own.name);
  return device ?? null;
}

/**
 * The app's side of the core (the Android app's Engine.kt): starts it (through the native module), turns its events
 * into the state the pages observe (AppStorage, keys in `K`), and sends its commands. One per app: the core keeps the
 * account and the session.
 *
 * The phone only views and controls PCs: nothing here shares the phone's screen or takes input for it.
 */
export class Engine {
  private static instance: Engine | null = null;
  private context: common.UIAbilityContext;
  private prefs: preferences.Preferences;
  /** The text last sent to the PC's clipboard (its echo is not put back on the phone's). */
  private clipSent: string = '';
  private net: connection.NetConnection | null = null;
  private currentNet: number = -1;
  private keepingAlive: boolean = false;
  ownDeviceId: string = '';
  /**
   * The PC whose session the app's last run had when it was cut off (swiped away from the recent tasks, or closed by
   * the system): its id, taken once at the start. That PC still holds the session until it gives up waiting for the
   * phone (about a minute), and its card says this phone controls it (a user's Android phone, 2026-12-07): the app
   * ends it once the device list comes (endLeftSession).
   */
  private leftSession: string = '';
  /** The PC whose left-behind session the app ended (endLeftSession): a Connect to it takes it over unasked. */
  private endedLeft: string = '';
  /** Where files from the PC go: the app's own folder (Save puts one where the Files app shows it). */
  receiveFolder: string = '';

  private constructor(context: common.UIAbilityContext) {
    this.context = context;
    this.prefs = preferences.getPreferencesSync(context, { name: 'engine' });
    this.leftSession = this.prefs.getSync(LIVE_SESSION, '') as string;
    if (this.leftSession.length > 0) {
      this.forgetLiveSession();
    }
    this.receiveFolder = context.filesDir + '/Download';
    AppStorage.setOrCreate<string>(K.screen, AppScreen.Login);
    AppStorage.setOrCreate<Device>(K.sessionDevice, new Device());
    AppStorage.setOrCreate<Array<Device>>(K.devices, []);
    AppStorage.setOrCreate<string>(K.error, '');
    AppStorage.setOrCreate<boolean>(K.busy, true);
    AppStorage.setOrCreate<SessionState>(K.session, new SessionState());
    AppStorage.setOrCreate<Figures>(K.figures, new Figures());
    AppStorage.setOrCreate<SuperScreen>(K.superScreen, new SuperScreen());
    AppStorage.setOrCreate<Screens>(K.screens, new Screens());
    AppStorage.setOrCreate<RemotePointer>(K.pointer, new RemotePointer());
    AppStorage.setOrCreate<boolean>(K.pointerVisible, true);
    AppStorage.setOrCreate<number>(K.decoderLimit, 0);
    AppStorage.setOrCreate<boolean>(K.metered, false);
    AppStorage.setOrCreate<boolean>(K.syncClipboard, this.prefs.getSync(SYNC_CLIPBOARD, true) as boolean);
    AppStorage.setOrCreate<Array<TransferJob>>(K.transfers, []);
    AppStorage.setOrCreate<RemoteListing>(K.listing, new RemoteListing());
    AppStorage.setOrCreate<boolean>(K.listingLoading, true);
    AppStorage.setOrCreate<Note>(K.pcNotice, new Note());
    AppStorage.setOrCreate<RelayChoice>(K.relayChoice, RelayChoice.of(
      this.prefs.getSync(RELAY_ALWAYS, false) as boolean, this.prefs.getSync(RELAY_SERVER, '') as string));
    AppStorage.setOrCreate<Array<RelayServer>>(K.relays, []);
    AppStorage.setOrCreate<boolean>(K.helping, false);
    AppStorage.setOrCreate<VideoSize>(K.videoSize, new VideoSize());
    AppStorage.setOrCreate<Decoding>(K.decoding, new Decoding());

    queqiao.start(context.filesDir, Engine.deviceName(), (json: string) => this.onEvent(json));
    // What this phone decodes in hardware, and what its decoders take: with H.265 the PC's "Automatic" may send it;
    // the PC is never asked for a picture larger than the decoders decode as fast as it comes.
    this.command('{"decoders":' + queqiao.decoders() + '}');
    // Where files from the PC go.
    try {
      fs.mkdirSync(this.receiveFolder, true);
    } catch (e) {
    }
    this.command(Json.of('files_folder', this.receiveFolder));
    this.watchNetwork();
    this.sendRelayChoice();
    // The saved login, if there is one.
    this.command(Json.of('resume', new Json()));
  }

  static start(context: common.UIAbilityContext): Engine {
    if (Engine.instance === null) {
      Engine.instance = new Engine(context);
    }
    return Engine.instance;
  }

  static get(): Engine {
    return Engine.instance as Engine;
  }

  command(json: string): boolean {
    return queqiao.command(json);
  }

  private set<T>(key: string, value: T): void {
    AppStorage.setOrCreate<T>(key, value);
  }

  private screen(): string {
    return AppStorage.get<string>(K.screen) ?? AppScreen.Login;
  }

  private sessionState(): SessionState {
    return AppStorage.get<SessionState>(K.session) ?? new SessionState();
  }

  // The account.

  /** The login page: an account that exists (a name the server does not know is refused, never made). */
  logIn(server: string, pin: string, user: string, password: string): void {
    this.set<boolean>(K.busy, true);
    this.set<string>(K.error, '');
    this.command(Json.of('login', Engine.loginFields(server, pin, user, password)));
  }

  /** The sign-up page: a new account, the password typed twice (the core checks both and the server's rules). */
  signUp(server: string, pin: string, user: string, password: string, repeat: string): void {
    this.set<boolean>(K.busy, true);
    this.set<string>(K.error, '');
    this.command(Json.of('sign_up', Engine.loginFields(server, pin, user, password).put('repeat', repeat)));
  }

  private static loginFields(server: string, pin: string, user: string, password: string): Json {
    return new Json().put('server', server.trim()).put('pin', pin.trim().toLowerCase()).put('user', user.trim())
      .put('password', password);
  }

  clearError(): void {
    this.set<string>(K.error, '');
  }

  /** Why the core did not send the login or sign-up form (its "problem"), in the phone's language. */
  private static problemText(problem: string): string {
    switch (problem) {
      case 'server':
        return Res.s('fill_in_server');
      case 'missing':
        return Res.s('fill_in_login');
      case 'name':
        return Res.s('name_rules');
      case 'password':
        return Res.s('password_rules');
      case 'repeat':
        return Res.s('passwords_differ');
      default:
        return '';
    }
  }

  logOut(): void {
    this.command(Json.of('log_out', new Json()));
  }

  // Sessions.

  /**
   * A session with `device`; `takeOver`: from the device of the account controlling it (the person confirmed);
   * `directOnce`: this once without "always through a relay server".
   */
  connect(device: Device, takeOver: boolean = false, directOnce: boolean = false): void {
    this.set<Array<TransferJob>>(K.transfers, []);
    this.set<RemoteListing>(K.listing, new RemoteListing());
    this.set<Note>(K.pcNotice, new Note());
    this.set<SessionState>(K.session, new SessionState());
    this.set<Figures>(K.figures, new Figures());
    this.set<SuperScreen>(K.superScreen, new SuperScreen());
    this.set<RemotePointer>(K.pointer, new RemotePointer());
    this.set<boolean>(K.pointerVisible, true);
    this.set<number>(K.decoderLimit, 0);
    this.set<Device>(K.sessionDevice, device);
    this.set<string>(K.screen, AppScreen.Session);
    // Kept until the session ends here: a run cut off before (swiped away) leaves it for the next (leftSession).
    this.prefs.putSync(LIVE_SESSION, device.id);
    this.prefs.flush();
    this.command(Json.of('connect', new Json().put('device', device.id).put('take_over', takeOver)
      .put('direct_once', directOnce)));
  }

  /** Ends another device's session with `device` (the being-controlled banner's Disconnect). */
  endControl(device: Device): void {
    this.command(Json.of('end_control', device.id));
  }

  disconnect(): void {
    this.command(Json.of('disconnect', new Json()));
    this.forgetLiveSession();
    this.set<string>(K.screen, AppScreen.Devices);
  }

  /**
   * `device`'s card says this phone controls it, and it is the session the app's last run left behind: a Connect takes
   * it over without asking (the person would be asked whether to disconnect their own phone).
   */
  heldByLastRun(device: Device): boolean {
    const devices = AppStorage.get<Array<Device>>(K.devices) ?? [];
    const own = devices.find((d: Device) => d.id === this.ownDeviceId);
    return device.id === this.endedLeft && device.controlledBy.length > 0 && own !== undefined &&
      device.controlledBy === own.name;
  }

  private forgetLiveSession(): void {
    this.prefs.deleteSync(LIVE_SESSION);
    this.prefs.flush();
  }

  /**
   * The session the app's last run left behind (leftSession), ended on the first device list that has this phone in
   * it: only while that PC's card says this phone controls it (not another device that took it meanwhile).
   */
  private endLeftSession(devices: Array<Device>): void {
    const left = this.leftSession;
    if (left.length === 0 || this.ownDeviceId.length === 0 ||
      devices.find((d: Device) => d.id === this.ownDeviceId) === undefined) {
      return;
    }
    this.leftSession = '';
    const device = leftBehind(left, this.ownDeviceId, devices);
    if (device !== null) {
      this.endedLeft = device.id;
      this.endControl(device);
    }
  }

  removeDevice(device: Device): void {
    this.command(Json.of('remove_device', device.id));
  }

  // Input: the picture's 0..1 coordinates, buttons, the wheel, keys by scancode.

  move(x: number, y: number): void {
    this.command(Json.of('move', new Json().put('x', x).put('y', y)));
  }

  button(name: string, down: boolean): void {
    this.command(Json.of('button', new Json().put('button', name).put('down', down)));
  }

  wheel(delta: number, horizontal: boolean = false): void {
    this.command(Json.of('wheel', new Json().put('delta', Math.trunc(delta)).put('horizontal', horizontal)));
  }

  key(scancode: number, extended: boolean, down: boolean): void {
    this.command(Json.of('key', new Json().put('scancode', scancode).put('extended', extended).put('down', down)));
  }

  remote(name: string): void {
    this.command(Json.of('command', name));
  }

  password(text: string): void {
    this.command(Json.of('password', text));
  }

  sendClipboard(text: string): void {
    this.command(Json.of('clipboard', text));
  }

  /** Text typed on the PC as characters (any language). */
  typeText(text: string): void {
    this.command(Json.of('text', text));
  }

  /** A relative pointer move in mouse counts (that PC's pointer hidden: games read movement, not positions). */
  delta(dx: number, dy: number): void {
    this.command(Json.of('delta', new Json().put('dx', dx).put('dy', dy)));
  }

  /**
   * The app left the phone's screen (`paused`) or came back: the PC makes no pictures and sends no sound meanwhile;
   * back, a keyframe at once, and the sound when `sound` (the app's switch).
   */
  pause(paused: boolean, sound: boolean): void {
    this.command(Json.of('pause', new Json().put('paused', paused).put('sound', sound)));
  }

  /** The relay switch and relay server: kept, and the session reconnects with them (the core says when: a note). */
  chooseRelay(choice: RelayChoice): void {
    this.set<RelayChoice>(K.relayChoice, choice);
    this.prefs.putSync(RELAY_ALWAYS, choice.always);
    this.prefs.putSync(RELAY_SERVER, choice.server);
    this.prefs.flush();
    this.sendRelayChoice();
  }

  private sendRelayChoice(): void {
    const choice = AppStorage.get<RelayChoice>(K.relayChoice) ?? new RelayChoice();
    this.command(Json.of('relay', new Json().put('always', choice.always).put('server', choice.server)));
  }

  /** The account's relay servers, to choose from: they come in K.relays. */
  askRelays(): void {
    this.command(Json.of('relays', new Json()));
  }

  setSyncClipboard(on: boolean): void {
    this.set<boolean>(K.syncClipboard, on);
    this.prefs.putSync(SYNC_CLIPBOARD, on);
    this.prefs.flush();
  }

  /**
   * The phone's clipboard text to the PC, read in the Paste button's click (HarmonyOS lets an app read the clipboard
   * only from its paste button, never by itself): true when something was sent.
   */
  async pasteToPc(): Promise<boolean> {
    try {
      const data = await pasteboard.getSystemPasteboard().getData();
      let text = '';
      for (let i = 0; i < data.getRecordCount(); i++) {
        const record = data.getRecord(i);
        if (record.plainText) {
          text = record.plainText;
          break;
        }
      }
      if (text.length === 0) {
        return false;
      }
      this.clipSent = text;
      this.sendClipboard(text);
      return true;
    } catch (e) {
      return false;
    }
  }

  /**
   * The phone's default network watched: a new one during a session makes the core look at its network at once (not
   * at its next check, up to 2 s later); and whether it is metered (mobile data, a hotspot) for the data warning.
   */
  private watchNetwork(): void {
    try {
      const net = connection.createNetConnection();
      net.on('netAvailable', (handle: connection.NetHandle) => {
        if (this.currentNet !== -1 && this.currentNet !== handle.netId) {
          this.networkChanged();
        }
        this.currentNet = handle.netId;
      });
      net.on('netLost', (handle: connection.NetHandle) => {
        if (this.currentNet === handle.netId) {
          this.currentNet = -1;
          this.networkChanged();
        }
      });
      net.on('netCapabilitiesChange', (info: connection.NetCapabilityInfo) => {
        const caps = info.netCap.networkCap ?? [];
        this.set<boolean>(K.metered, !caps.includes(connection.NetCap.NET_CAPABILITY_NOT_METERED));
      });
      net.register(() => {
      });
      this.net = net;
    } catch (e) {
    }
  }

  private networkChanged(): void {
    if (this.screen() === AppScreen.Session) {
      this.command(Json.of('network_changed', new Json()));
    }
  }

  // Files (the core's files.rs).

  /** A session is open with a PC that files can go to and come from. */
  get sessionOpen(): boolean {
    const stage = this.sessionState().stage;
    return this.screen() === AppScreen.Session && (stage === 'connected' || stage === 'picture');
  }

  /** The PC's folder `path` ("" : its places): the listing comes into K.listing. */
  listFolder(path: string): void {
    this.set<boolean>(K.listingLoading, true);
    this.command(Json.of('list_folder', path));
  }

  /** The PC's files and folders `paths` to the phone's folder. */
  fetch(paths: Array<string>): void {
    this.command(Json.of('fetch', new Json().put('paths', paths)));
  }

  /**
   * The phone's documents `uris` (picked) to the PC's folder `folder` ("" : its Queqiao downloads folder): each opened
   * here, its descriptor duplicated for the core (which owns and closes the copy), ours closed at once.
   */
  sendFiles(uris: Array<string>, folder: string): void {
    const files: Array<Json> = [];
    let unopened = 0;
    for (const uri of uris) {
      try {
        const file = fs.openSync(uri, fs.OpenMode.READ_ONLY);
        const fd = queqiao.dupFd(file.fd);
        const name = file.name;
        fs.closeSync(file);
        if (fd < 0) {
          unopened++;
          continue;
        }
        files.push(new Json().put('fd', fd).put('name', name));
      } catch (e) {
        unopened++;
      }
    }
    if (unopened > 0) {
      Engine.toast(Res.plural('files_unopened', unopened, unopened));
    }
    if (files.length > 0) {
      this.command(Json.of('send_files', new Json().put('files', files).put('folder', folder)));
    }
  }

  pauseTransfer(id: number, paused: boolean): void {
    this.command(Json.of('pause_transfer', new Json().put('id', id).put('paused', paused)));
  }

  cancelTransfer(id: number): void {
    this.command(Json.of('cancel_transfer', id));
  }

  clearTransfers(): void {
    this.command(Json.of('clear_transfers', new Json()));
  }

  /** A continuous task (data transfer) while files move, so they go on with the app in the background. */
  private keepAliveFor(jobs: Array<TransferJob>): void {
    const active = jobs.filter((job: TransferJob) => !job.finished).length > 0;
    if (active === this.keepingAlive ||
      !canIUse('SystemCapability.ResourceSchedule.BackgroundTaskManager.ContinuousTask')) {
      return;
    }
    this.keepingAlive = active;
    if (!active) {
      backgroundTaskManager.stopBackgroundRunning(this.context).catch(() => {
      });
      return;
    }
    const info: wantAgent.WantAgentInfo = {
      wants: [{ bundleName: this.context.abilityInfo.bundleName, abilityName: this.context.abilityInfo.name }],
      actionType: wantAgent.OperationType.START_ABILITY,
      requestCode: 0,
      actionFlags: [wantAgent.WantAgentFlags.UPDATE_PRESENT_FLAG]
    };
    wantAgent.getWantAgent(info).then((agent: WantAgent) => {
      return backgroundTaskManager.startBackgroundRunning(this.context,
        backgroundTaskManager.BackgroundMode.DATA_TRANSFER, agent);
    }).catch(() => {
      this.keepingAlive = false;
    });
  }

  /** Helping someone: their help ID and code (empty: the person there is asked). */
  help(id: string, code: string): void {
    this.set<boolean>(K.helping, true);
    this.set<string>(K.error, '');
    this.command(Json.of('help', new Json().put('id', id.trim()).put('code', code.trim())));
  }

  wake(device: Device): void {
    this.command(Json.of('wake', device.id));
  }

  picture(fps: number, quality: string): void {
    this.command(Json.of('picture', new Json().put('fps', fps).put('quality', quality)));
  }

  showScreen(n: number): void {
    this.command(Json.of('screen', n));
  }

  /** Super Screen: a virtual screen on the PC of `width` x `height` at `refresh` Hz and Windows' `scale` (%). */
  superScreen(width: number, height: number, refresh: number, scale: number): void {
    this.command(Json.of('super_screen', new Json().put('width', width).put('height', height).put('refresh', refresh)
      .put('scale', scale)));
  }

  /** The picture's short side at most `shortSide` pixels (1080, 720), or 0 for the PC's own screen size. */
  resolution(shortSide: number): void {
    this.command(Json.of('resolution', shortSide));
  }

  muteSpeakers(mute: boolean): void {
    this.command(Json.of('mute_speakers', mute));
  }

  /** Off: the PC's speakers muted from here stay muted after the session. */
  restoreSpeakers(on: boolean): void {
    this.command(Json.of('restore_speakers', on));
  }

  maxBitrate(kbit: number): void {
    this.command(Json.of('max_bitrate', kbit));
  }

  // The core's events (on the main thread).

  private onEvent(text: string): void {
    const event = Fields.parse(text);
    if (event === null) {
      return;
    }
    if (event.has('logged_in')) {
      this.ownDeviceId = event.obj('logged_in').str('device');
      this.set<boolean>(K.busy, false);
      this.set<string>(K.error, '');
      if (this.screen() === AppScreen.Login) {
        this.set<string>(K.screen, AppScreen.Devices);
      }
    } else if (event.has('logged_out')) {
      this.set<boolean>(K.busy, false);
      this.set<string>(K.screen, AppScreen.Login);
    } else if (event.has('devices')) {
      const devices = event.list('devices').map((d: Fields) => Device.of(d));
      this.set<Array<Device>>(K.devices, devices);
      this.endLeftSession(devices);
    } else if (event.has('error')) {
      const error = event.obj('error');
      this.set<boolean>(K.busy, false);
      this.set<boolean>(K.helping, false);
      const problem = Engine.problemText(error.str('problem'));
      this.set<string>(K.error, problem.length > 0 ? problem : error.str('message'));
    } else if (event.has('session')) {
      this.onSession(event.obj('session'));
    } else if (event.has('password_needed')) {
      const state = this.sessionState().copy();
      state.passwordNeeded = true;
      this.set<SessionState>(K.session, state);
    } else if (event.has('password_result')) {
      if (event.obj('password_result').bool('ok')) {
        const state = this.sessionState().copy();
        state.passwordNeeded = false;
        this.set<SessionState>(K.session, state);
      }
    } else if (event.has('clipboard')) {
      // The PC's clipboard on the phone, when shared.
      const clip = event.str('clipboard');
      if (!(AppStorage.get<boolean>(K.syncClipboard) ?? true) || clip.length === 0 || clip === this.clipSent) {
        return;
      }
      try {
        pasteboard.getSystemPasteboard().setData(pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, clip));
      } catch (e) {
      }
    } else if (event.has('stats')) {
      const s = event.obj('stats');
      const figures = new Figures();
      figures.fps = s.num('fps');
      figures.mbps = s.num('mbps');
      figures.rttMs = s.numOrNull('rtt_ms');
      figures.relayed = s.bool('relayed');
      figures.lossPercent = s.numOrNull('loss');
      figures.agentMs = s.numOrNull('agent_ms');
      figures.mbTotal = s.num('mb_total');
      this.set<Figures>(K.figures, figures);
    } else if (event.has('super_screen')) {
      const s = event.obj('super_screen');
      const state = new SuperScreen();
      state.on = s.bool('on');
      state.width = s.num('width');
      state.height = s.num('height');
      state.note = s.str('note');
      this.set<SuperScreen>(K.superScreen, state);
    } else if (event.has('pointer')) {
      const pointer = Engine.pointerOf(event.obj('pointer'));
      if (pointer !== null) {
        this.set<RemotePointer>(K.pointer, pointer);
      }
    } else if (event.has('pointer_visible')) {
      this.set<boolean>(K.pointerVisible, event.bool('pointer_visible', true));
    } else if (event.has('decoder_limit')) {
      this.set<number>(K.decoderLimit, event.num('decoder_limit'));
    } else if (event.has('screens')) {
      const s = event.obj('screens');
      const screens = new Screens();
      screens.count = Math.max(1, s.count('sizes'));
      screens.current = s.num('current');
      this.set<Screens>(K.screens, screens);
    } else if (event.has('transfers')) {
      const jobs = event.list('transfers').map((j: Fields) => TransferJob.of(j));
      this.set<Array<TransferJob>>(K.transfers, jobs);
      this.keepAliveFor(jobs);
    } else if (event.has('listing')) {
      this.set<RemoteListing>(K.listing, RemoteListing.of(event.obj('listing')));
      this.set<boolean>(K.listingLoading, false);
    } else if (event.has('files_problem')) {
      Engine.toast(Res.f('files_problem', event.str('files_problem')));
    } else if (event.has('notice')) {
      // A notice from the PC or the server: over the picture during a session, a short message elsewhere.
      const notice = event.str('notice');
      if (notice.length > 0) {
        if (this.screen() === AppScreen.Session) {
          this.set<Note>(K.pcNotice, Note.of(notice));
        } else {
          Engine.toast(notice);
        }
      }
    } else if (event.has('relays')) {
      const relays: Array<RelayServer> = [];
      for (const r of event.list('relays')) {
        const relay = new RelayServer();
        relay.name = r.str('name');
        relay.place = r.str('place');
        relay.placeZh = r.str('place_zh');
        if (relay.name.length > 0) {
          relays.push(relay);
        }
      }
      this.set<Array<RelayServer>>(K.relays, relays);
    } else if (event.has('relay_choice')) {
      Engine.toast(Res.s(event.obj('relay_choice').bool('now') ? 'relay_now' : 'relay_next'));
    } else if (event.has('help_granted')) {
      const g = event.obj('help_granted');
      this.set<boolean>(K.helping, false);
      this.set<SessionState>(K.session, new SessionState());
      this.set<Figures>(K.figures, new Figures());
      this.set<Device>(K.sessionDevice, Device.make(g.str('id'), g.str('name')));
      this.set<string>(K.screen, AppScreen.Session);
    } else if (event.has('video_size')) {
      // The native decoder's: the picture's size.
      const s = event.obj('video_size');
      const size = new VideoSize();
      size.width = s.num('width');
      size.height = s.num('height');
      this.set<VideoSize>(K.videoSize, size);
    } else if (event.has('decoding')) {
      const d = event.obj('decoding');
      const decoding = new Decoding();
      decoding.codec = d.str('codec');
      decoding.width = d.num('width');
      decoding.height = d.num('height');
      decoding.decoder = d.str('decoder');
      decoding.software = d.bool('software');
      this.set<Decoding>(K.decoding, decoding);
    }
  }

  private onSession(s: Fields): void {
    const state = this.sessionState().copy();
    const stage = s.str('state');
    if (stage === 'ended' || stage === 'failed' || stage === 'busy') {
      this.forgetLiveSession();
    }
    switch (stage) {
      case 'path':
        state.relayed = s.bool('relayed');
        state.path = s.str('path');
        state.relay = s.str('relay');
        state.relayZh = s.str('relay_zh');
        break;
      case 'failed':
        state.stage = 'failed';
        state.message = s.str('message');
        state.noRelay = s.bool('no_relay');
        break;
      case 'busy':
        // Another device has the PC: the session screen asks whether to take control.
        state.stage = 'busy';
        state.controller = s.str('controller');
        state.mayTakeOver = s.bool('may_take_over');
        break;
      case 'ended':
        if (this.keepingAlive) {
          this.keepAliveFor([]);
        }
        if (s.bool('files_cut_off')) {
          Engine.toast(Res.s('files_cut_off'));
        }
        if (this.screen() === AppScreen.Session) {
          this.set<string>(K.screen, AppScreen.Devices);
        }
        state.stage = 'ended';
        state.message = s.str('why');
        break;
      default:
        state.stage = stage;
        break;
    }
    this.set<SessionState>(K.session, state);
  }

  /** A short message at the bottom of the screen (Android's toast). */
  static toast(text: string): void {
    try {
      promptAction.showToast({ message: text, duration: 3000 });
    } catch (e) {
    }
  }

  /** A pointer event's picture: straight ARGB pixels (little-endian: B, G, R, A in memory, base64) into a PixelMap. */
  static pointerOf(p: Fields): RemotePointer | null {
    try {
      const width = p.num('width');
      const height = p.num('height');
      const bytes = new util.Base64Helper().decodeSync(p.str('argb'));
      if (width <= 0 || height <= 0 || bytes.length < width * height * 4) {
        return null;
      }
      const copy = new Uint8Array(width * height * 4);
      copy.set(bytes.subarray(0, width * height * 4));
      const pointer = new RemotePointer();
      pointer.pixels = image.createPixelMapSync(copy.buffer, {
        size: { width: width, height: height },
        srcPixelFormat: image.PixelMapFormat.BGRA_8888,
        pixelFormat: image.PixelMapFormat.RGBA_8888,
        alphaType: image.AlphaType.UNPREMUL
      });
      pointer.width = width;
      pointer.height = height;
      pointer.hotX = p.num('hot_x');
      pointer.hotY = p.num('hot_y');
      return pointer;
    } catch (e) {
      return null;
    }
  }

  /** As the device list shows this phone: its market name ("HUAWEI Mate 60 Pro"), else maker and model. */
  private static deviceName(): string {
    const market = deviceInfo.marketName ?? '';
    if (market.length > 0) {
      return market;
    }
    const maker = deviceInfo.manufacture ?? '';
    const model = deviceInfo.productModel ?? 'HarmonyOS';
    return model.toLowerCase().startsWith(maker.toLowerCase()) ? model : (maker + ' ' + model).trim();
  }
}
