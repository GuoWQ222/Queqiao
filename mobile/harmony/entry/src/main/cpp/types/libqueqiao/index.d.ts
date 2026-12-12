/**
 * The app's native module (entry/src/main/cpp/napi_init.cpp): the Rust core of crates/queqiao-mobile through its C
 * interface, the video decoder on the XComponent's surface, and the PC's sound.
 */

/** Starts the core once per process: `folder` for this device's files, `deviceName` as the device list shows it. */
export const start: (folder: string, deviceName: string, onEvent: (json: string) => void) => boolean;

/** A complete invitation as "id/code", or an empty string for ordinary text. */
export const parseInvitation: (text: string) => string;

/** A command as JSON (see Core::command in the core); false when it is not understood. */
export const command: (json: string) => boolean;

/** What the phone's decoders take, as the core's {"decoders": ...} wants it (JSON). */
export const decoders: () => string;

/** The decoder onto the XComponent's surface (its ID); a keyframe is asked for at once. */
export const pictureStart: (surfaceId: string) => boolean;

/** The decoder ends (the surface goes, or the session). */
export const pictureStop: () => void;

/** What decodes the picture now (JSON: codec, width, height, decoder, software, decode_ms, shown). */
export const decoding: () => string;

/** The PC's sound on the phone (OHAudio, low latency), from the core's jitter buffer. */
export const audioStart: () => void;

export const audioStop: () => void;

/** Nothing heard on the phone (the samples are still taken). */
export const audioMute: (muted: boolean) => void;

/** A descriptor duplicated for the core to own (a picked document sent to the PC); -1 if it could not be. */
export const dupFd: (fd: number) => number;
