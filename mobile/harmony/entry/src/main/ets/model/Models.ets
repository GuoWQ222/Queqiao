import { image } from '@kit.ImageKit';
import { Fields } from '../common/Json';

/** One device of the account, as the list shows it (the core leaves phones and HarmonyOS devices out). */
export class Device {
  id: string = '';
  name: string = '';
  online: boolean = false;
  controllable: boolean = false;
  /** Another device of the account controlling it now, empty for none. */
  controlledBy: string = '';

  static of(f: Fields): Device {
    const d = new Device();
    d.id = f.str('id');
    d.name = f.str('name');
    d.online = f.bool('online');
    d.controllable = f.bool('controllable');
    d.controlledBy = f.str('controlled_by');
    return d;
  }

  static make(id: string, name: string): Device {
    const d = new Device();
    d.id = id;
    d.name = name;
    d.online = true;
    d.controllable = true;
    return d;
  }
}

/** Where the app is: logging in, the device list, a session. */
export enum AppScreen { Login = 'login', Devices = 'devices', Session = 'session' }

/** What a session shows over its picture. */
export class SessionState {
  stage: string = 'connecting';
  relayed: boolean = false;
  path: string = '';
  /** The relay's place ("Shanghai"; `relayZh` "上海"), empty when direct or unnamed. */
  relay: string = '';
  relayZh: string = '';
  message: string = '';
  passwordNeeded: boolean = false;
  /** "busy": another device controls the PC (`controller`; empty: someone of another account helping). */
  controller: string = '';
  mayTakeOver: boolean = false;
  /** "failed": no relay server could carry it while "always through a relay server" is on. */
  noRelay: boolean = false;

  copy(): SessionState {
    const s = new SessionState();
    s.stage = this.stage;
    s.relayed = this.relayed;
    s.path = this.path;
    s.relay = this.relay;
    s.relayZh = this.relayZh;
    s.message = this.message;
    s.passwordNeeded = this.passwordNeeded;
    s.controller = this.controller;
    s.mayTakeOver = this.mayTakeOver;
    s.noRelay = this.noRelay;
    return s;
  }
}

/** How sessions reach the PC (the Network page; kept). */
export class RelayChoice {
  always: boolean = false;
  server: string = '';

  static of(always: boolean, server: string): RelayChoice {
    const c = new RelayChoice();
    c.always = always;
    c.server = server;
    return c;
  }
}

/** A relay server the account offers: its name and place in English and Chinese. */
export class RelayServer {
  name: string = '';
  place: string = '';
  placeZh: string = '';
}

/** The session's figures, once a second (as the desktop's card). */
export class Figures {
  fps: number = 0;
  mbps: number = 0;
  rttMs: number | null = null;
  relayed: boolean = false;
  lossPercent: number | null = null;
  agentMs: number | null = null;
  mbTotal: number = 0;
}

/**
 * About how long a change on the PC takes to show here: the PC's time for the frame, half the round trip, the phone's
 * decoding; null until the round trip is known.
 */
export function frameDelayMs(f: Figures, decodeMs: number): number | null {
  const rtt = f.rttMs;
  if (rtt === null) {
    return null;
  }
  return (f.agentMs ?? 0) + rtt / 2 + decodeMs;
}

/** Something said once over the picture or as a toast; `at` tells two alike apart. */
export class Note {
  text: string = '';
  at: number = 0;

  static of(text: string): Note {
    const n = new Note();
    n.text = text;
    n.at = Date.now() + Math.random();
    return n;
  }
}

/** That PC's pointer as it last showed it: its picture and the point in it that points. */
export class RemotePointer {
  pixels: image.PixelMap | null = null;
  width: number = 0;
  height: number = 0;
  hotX: number = 0;
  hotY: number = 0;
}

/** The PC's screens: how many and which one is shown. */
export class Screens {
  count: number = 1;
  current: number = 0;
}

/** Super Screen as the PC last told it. */
export class SuperScreen {
  on: boolean = false;
  width: number = 0;
  height: number = 0;
  note: string = '';
}

/** What decodes the picture now (the native decoder's word), for the Network page. */
export class Decoding {
  codec: string = '';
  width: number = 0;
  height: number = 0;
  decoder: string = '';
  software: boolean = false;
}

/** The picture's size from the decoder (0 until the first keyframe). */
export class VideoSize {
  width: number = 0;
  height: number = 0;
}

/**
 * The display's cutouts (a camera's hole) in the window, in vp: how far in from the left and the top they reach, and
 * where those on the right and at the bottom begin (from the left and the top; -1: none there).
 */
export class Cutout {
  left: number = 0;
  top: number = 0;
  rightFrom: number = -1;
  bottomFrom: number = -1;
}

/** One transfer as the core reports it. */
export class TransferJob {
  id: number = 0;
  name: string = '';
  /** The phone sends it (false: it comes to the phone). */
  sending: boolean = false;
  files: number = 0;
  filesDone: number = 0;
  bytes: number = 0;
  bytesDone: number = 0;
  /** waiting, going, paused, done, failed, cancelled. */
  state: string = '';
  reason: string = '';
  /** Received: the file, or the folder it came in, on the phone. */
  arrived: string = '';
  canPause: boolean = false;
  /** Done, failed or cancelled. */
  finished: boolean = false;
  /** 0..1 of the bytes. */
  fraction: number = 0;

  static of(f: Fields): TransferJob {
    const j = new TransferJob();
    j.id = f.num('id');
    j.name = f.str('name');
    j.sending = f.bool('sending');
    j.files = f.num('files');
    j.filesDone = f.num('files_done');
    j.bytes = f.num('bytes');
    j.bytesDone = f.num('bytes_done');
    j.state = f.str('state');
    j.reason = f.str('reason');
    j.arrived = f.str('arrived');
    j.canPause = f.bool('can_pause');
    j.finished = j.state === 'done' || j.state === 'failed' || j.state === 'cancelled';
    j.fraction = j.bytes > 0 ? Math.min(1, Math.max(0, j.bytesDone / j.bytes)) : (j.state === 'done' ? 1 : 0);
    return j;
  }
}

/** One entry of a PC folder. */
export class RemoteEntry {
  name: string = '';
  path: string = '';
  label: string = '';
  /** file, folder, drive, place. */
  kind: string = '';
  size: number = 0;
  /** Seconds since 1970, 0 when unknown. */
  modified: number = 0;
  isFile: boolean = false;
}

/** A PC folder as listed ("" : its places); `error` says why it could not be read. */
export class RemoteListing {
  path: string = '';
  parent: string = '';
  error: string = '';
  entries: Array<RemoteEntry> = [];

  static of(f: Fields): RemoteListing {
    const l = new RemoteListing();
    l.path = f.str('path');
    l.parent = f.str('parent');
    l.error = f.str('error');
    for (const e of f.list('entries')) {
      const entry = new RemoteEntry();
      entry.name = e.str('name');
      entry.path = e.str('path');
      entry.label = e.str('label') || entry.name;
      entry.kind = e.str('kind');
      entry.size = e.num('size');
      entry.modified = e.num('modified');
      entry.isFile = entry.kind === 'file';
      l.entries.push(entry);
    }
    return l;
  }
}

/** The AppStorage keys the pages observe (the Engine writes them, as Android's StateFlows). */
export class K {
  static readonly screen: string = 'qq.screen';
  static readonly sessionDevice: string = 'qq.sessionDevice';
  static readonly devices: string = 'qq.devices';
  static readonly error: string = 'qq.error';
  static readonly busy: string = 'qq.busy';
  static readonly session: string = 'qq.session';
  static readonly figures: string = 'qq.figures';
  static readonly superScreen: string = 'qq.superScreen';
  static readonly screens: string = 'qq.screens';
  static readonly pointer: string = 'qq.pointer';
  static readonly pointerVisible: string = 'qq.pointerVisible';
  static readonly decoderLimit: string = 'qq.decoderLimit';
  static readonly metered: string = 'qq.metered';
  static readonly syncClipboard: string = 'qq.syncClipboard';
  static readonly transfers: string = 'qq.transfers';
  static readonly listing: string = 'qq.listing';
  static readonly listingLoading: string = 'qq.listingLoading';
  static readonly pcNotice: string = 'qq.pcNotice';
  static readonly relayChoice: string = 'qq.relayChoice';
  static readonly relays: string = 'qq.relays';
  static readonly helping: string = 'qq.helping';
  static readonly videoSize: string = 'qq.videoSize';
  static readonly decoding: string = 'qq.decoding';
  static readonly landscape: string = 'qq.landscape';
  static readonly windowWidth: string = 'qq.windowWidth';
  static readonly windowHeight: string = 'qq.windowHeight';
  static readonly topInset: string = 'qq.topInset';
  static readonly bottomInset: string = 'qq.bottomInset';
  static readonly cutout: string = 'qq.cutout';
  static readonly foreground: string = 'qq.foreground';
}
