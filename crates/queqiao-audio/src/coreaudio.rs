//! Sound on macOS at 48 kHz stereo float, with the API of wasapi.rs and pulse.rs.
//!
//! - Playback: an output audio unit (the default output's unit follows the default device by itself; a named device
//!   gets the HAL's unit bound to it), which converts our 48 kHz to the device's rate. Its real-time callback takes
//!   from a ring that `write` fills up to 100 ms; `padding` counts what waits there.
//! - Microphones: the HAL's unit with input on, at the device's own rate (the unit does not convert the rate of what
//!   it records), resampled to 48 kHz in `read` (ring.rs). The Microphone permission is asked for first.
//! - The system's sound (loopback): ScreenCaptureKit (sck_sound.rs), macOS 13 and later.
//! - Devices are named as the system shows them; one is also found by its UID (the virtual microphone's hidden feed,
//!   drivers/queqiao-mac-mic) or by part of its name, as Windows finds them.
//! - Muting the speakers sets the output device's mute; ScreenCaptureKit takes the programs' sound before the device,
//!   so the session still hears it.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_audio_toolbox::{
    AURenderCallbackStruct, AudioComponentDescription, AudioComponentFindNext,
    AudioComponentInstanceDispose, AudioComponentInstanceNew, AudioOutputUnitStart,
    AudioOutputUnitStop, AudioUnit, AudioUnitGetProperty, AudioUnitInitialize, AudioUnitRender,
    AudioUnitRenderActionFlags, AudioUnitSetProperty, AudioUnitUninitialize,
};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectHasProperty,
    AudioObjectID, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::ring::{Resampler, Ring};
use crate::sck_sound::{SoundCounts, SystemSound};
use crate::{CHANNELS, DefaultMicrophone, MicrophoneUsers, SAMPLE_RATE, VirtualMicrophone};

/// The UID of the virtual microphone's feed (an output device hidden from every list): what is played into it comes
/// out of the microphone (drivers/queqiao-mac-mic).
pub const MICROPHONE_FEED_UID: &str = "QueqiaoMicrophoneFeed";
/// The UID and name of the virtual microphone programs record from.
pub const MICROPHONE_UID: &str = "QueqiaoMicrophone";
pub const MICROPHONE_NAME: &str = "Queqiao Microphone";
/// Where System Settings shows the Microphone list.
pub const MICROPHONE_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

/// What a playback stream keeps queued here at most: 100 ms, as WASAPI's buffer.
const BUFFER_FRAMES: usize = SAMPLE_RATE as usize / 10;
/// How often a stream bound to one device checks that the device is still there.
const ALIVE_CHECK: Duration = Duration::from_secs(1);

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

// The HAL's objects, scopes and properties (AudioHardware.h).
const SYSTEM: AudioObjectID = 1;
const UNKNOWN: AudioObjectID = 0;
const GLOBAL: u32 = code(b"glob");
const INPUT: u32 = code(b"inpt");
const OUTPUT: u32 = code(b"outp");
const MAIN: u32 = 0;
const DEVICES: u32 = code(b"dev#");
const DEFAULT_OUTPUT: u32 = code(b"dOut");
const DEFAULT_INPUT: u32 = code(b"dIn ");
const UID_TO_DEVICE: u32 = code(b"uidd");
const NAME: u32 = code(b"lnam");
const DEVICE_UID: u32 = code(b"uid ");
const STREAMS: u32 = code(b"stm#");
const ALIVE: u32 = code(b"livn");
const MUTE: u32 = code(b"mute");
const RUNNING_SOMEWHERE: u32 = code(b"gone");
const NOMINAL_RATE: u32 = code(b"nsrt");

// Audio units (AUComponent.h, AudioUnitProperties.h): their scopes are numbered, unlike the HAL's.
const UNIT_GLOBAL: u32 = 0;
const UNIT_INPUT: u32 = 1;
const UNIT_OUTPUT: u32 = 2;
const STREAM_FORMAT: u32 = 8;
const MAXIMUM_FRAMES: u32 = 14;
const RENDER_CALLBACK: u32 = 23;
const CURRENT_DEVICE: u32 = 2000;
const ENABLE_IO: u32 = 2003;
const INPUT_CALLBACK: u32 = 2005;

/// Test tones this process plays (lib.rs's Tone): while one plays, the system's sound includes this process's own;
/// otherwise it is left out, so the viewer's microphone played into the virtual one does not come back to them.
static OWN_SOUND: AtomicUsize = AtomicUsize::new(0);

/// Held while a test tone plays.
pub struct OwnSound;

impl OwnSound {
    pub fn wanted() -> OwnSound {
        OWN_SOUND.fetch_add(1, Ordering::Relaxed);
        OwnSound
    }
}

impl Drop for OwnSound {
    fn drop(&mut self) {
        OWN_SOUND.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the system's sound should include this process's own now.
pub(crate) fn own_sound_wanted() -> bool {
    OWN_SOUND.load(Ordering::Relaxed) > 0
}

/// No COM on macOS: kept so the shared code reads the same.
pub struct Com;

impl Com {
    pub fn init() -> Com {
        Com
    }
}

fn address(selector: u32, scope: u32, element: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: element,
    }
}

/// A property of plain data (a number, an id, a format), for which all zeros is a value.
fn read<T: Copy>(object: AudioObjectID, at: AudioObjectPropertyAddress) -> Option<T> {
    let mut value: T = unsafe { std::mem::zeroed() };
    let mut size = size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

/// A property that is a list of object ids (devices, streams).
fn read_ids(object: AudioObjectID, at: AudioObjectPropertyAddress) -> Vec<AudioObjectID> {
    let mut size = 0u32;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let mut ids = vec![UNKNOWN; size as usize / size_of::<AudioObjectID>()];
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(ids.as_mut_ptr().cast()).unwrap_or(NonNull::dangling()),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    ids
}

/// An object's name.
fn name_of(object: AudioObjectID) -> Option<String> {
    string_of(object, NAME)
}

/// A device's UID: the same after a restart, unlike its id.
fn uid_of(device: AudioObjectID) -> Option<String> {
    string_of(device, DEVICE_UID)
}

/// A property that is a string.
fn string_of(object: AudioObjectID, selector: u32) -> Option<String> {
    let at = address(selector, GLOBAL, MAIN);
    let mut name: *const CFString = std::ptr::null();
    let mut size = size_of::<*const CFString>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&at),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut name).cast(),
        )
    };
    // The caller owns the string it gets.
    let name = NonNull::new(name.cast_mut()).filter(|_| status == 0)?;
    Some(unsafe { CFRetained::from_raw(name) }.to_string())
}

fn writable(object: AudioObjectID, at: AudioObjectPropertyAddress) -> bool {
    let mut settable: u8 = 0;
    unsafe {
        AudioObjectHasProperty(object, NonNull::from(&at))
            && AudioObjectIsPropertySettable(
                object,
                NonNull::from(&at),
                NonNull::from(&mut settable),
            ) == 0
            && settable != 0
    }
}

fn write<T>(
    object: AudioObjectID,
    at: AudioObjectPropertyAddress,
    value: &T,
) -> Result<(), String> {
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&at),
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            NonNull::from(value).cast(),
        )
    };
    match status {
        0 => Ok(()),
        error => Err(format!("CoreAudio error {}", four_cc(error))),
    }
}

/// A CoreAudio status as its four letters when it is one ('!dev'), else as a number.
fn four_cc(status: i32) -> String {
    let bytes = status.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        format!("'{}'", String::from_utf8_lossy(&bytes))
    } else {
        status.to_string()
    }
}

/// The device with this UID, hidden ones too (macOS 11's TranslateUIDToDevice).
fn device_by_uid(uid: &str) -> Option<AudioObjectID> {
    let uid = CFString::from_str(uid);
    let qualifier: *const CFString = &*uid;
    let at = address(UID_TO_DEVICE, GLOBAL, MAIN);
    let mut device = UNKNOWN;
    let mut size = size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&at),
            size_of::<*const CFString>() as u32,
            (&qualifier as *const *const CFString).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    (status == 0 && device != UNKNOWN).then_some(device)
}

/// The devices with streams in `scope` (INPUT, OUTPUT), with their names.
fn devices(scope: u32) -> Vec<(AudioObjectID, String)> {
    read_ids(SYSTEM, address(DEVICES, GLOBAL, MAIN))
        .into_iter()
        .filter(|&device| !read_ids(device, address(STREAMS, scope, MAIN)).is_empty())
        .filter_map(|device| Some((device, name_of(device)?)))
        .collect()
}

/// The device `wanted` names in `scope`: by UID, by its name, or the first whose name holds it (case aside).
fn find(wanted: &str, scope: u32) -> Result<(AudioObjectID, String), String> {
    if let Some(device) = device_by_uid(wanted) {
        return Ok((device, wanted.to_string()));
    }
    let list = devices(scope);
    let lower = wanted.to_lowercase();
    list.iter()
        .find(|(_, name)| name == wanted)
        .or_else(|| {
            list.iter()
                .find(|(_, name)| name.to_lowercase().contains(&lower))
        })
        .cloned()
        .ok_or_else(|| format!("no sound device named like \"{wanted}\""))
}

fn default_device(scope: u32) -> Result<(AudioObjectID, String), String> {
    let selector = if scope == INPUT {
        DEFAULT_INPUT
    } else {
        DEFAULT_OUTPUT
    };
    let device = read::<AudioObjectID>(SYSTEM, address(selector, GLOBAL, MAIN))
        .filter(|&device| device != UNKNOWN)
        .ok_or(if scope == INPUT {
            "no microphone"
        } else {
            "no sound output"
        })?;
    Ok((
        device,
        name_of(device).unwrap_or_else(|| format!("device {device}")),
    ))
}

/// The outputs, by name.
pub fn render_devices() -> Vec<String> {
    devices(OUTPUT).into_iter().map(|(_, name)| name).collect()
}

/// Mutes or unmutes an output's speakers (`device`: a name or part of it; None: the default output), as Windows does:
/// silent here, still captured. Returns whether it was muted before. An output without a mute of its own (some
/// HDMI and USB devices) is muted channel by channel, else refused.
pub fn set_mute(device: Option<&str>, mute: bool) -> Result<bool, String> {
    let (id, name) = match device {
        Some(wanted) => find(wanted, OUTPUT)?,
        None => default_device(OUTPUT)?,
    };
    let main = address(MUTE, OUTPUT, MAIN);
    let switches: Vec<AudioObjectPropertyAddress> = if writable(id, main) {
        vec![main]
    } else {
        (1..=2)
            .map(|channel| address(MUTE, OUTPUT, channel))
            .filter(|&at| writable(id, at))
            .collect()
    };
    let first = switches
        .first()
        .ok_or_else(|| format!("{name} has no mute switch"))?;
    let before = read::<u32>(id, *first).unwrap_or(0) != 0;
    for at in &switches {
        write(id, *at, &u32::from(mute)).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(before)
}

/// Ends a session's mute but leaves the speakers muted: the mute switch, which the session's mute already is (the
/// person's volume control undoes it).
pub fn leave_muted(device: Option<&str>) -> Result<(), String> {
    set_mute(device, true).map(|_| ())
}

/// Ends a session's mute: the output back to `muted`, how it was before the session muted it.
pub fn restore_mute(device: Option<&str>, muted: bool) -> Result<(), String> {
    set_mute(device, muted).map(|_| ())
}

/// Which output `device` is (the default one with None), the same in every session: its name.
pub fn output_key(device: Option<&str>) -> Result<String, String> {
    let (_, name) = match device {
        Some(wanted) => find(wanted, OUTPUT)?,
        None => default_device(OUTPUT)?,
    };
    Ok(name)
}

/// Queqiao's own virtual microphone (drivers/queqiao-mac-mic), when installed: what is played into its hidden feed
/// (by UID) comes out of the microphone programs see.
pub fn virtual_microphone() -> Option<VirtualMicrophone> {
    device_by_uid(MICROPHONE_FEED_UID)?;
    let microphone = device_by_uid(MICROPHONE_UID)?;
    Some(VirtualMicrophone {
        speaker: MICROPHONE_FEED_UID.to_string(),
        microphone: name_of(microphone).unwrap_or_else(|| MICROPHONE_NAME.to_string()),
    })
}

/// Makes the input named like `name` (the virtual microphone) the default microphone; returns what it changed (one
/// role, 0, by the devices' UIDs).
pub fn make_default_microphone(name: &str) -> Result<DefaultMicrophone, String> {
    let (device, found) = find(name, INPUT)?;
    let ours = uid_of(device).ok_or_else(|| format!("{found} has no UID"))?;
    let before = default_device(INPUT).ok().map(|(device, _)| device);
    let mut made = DefaultMicrophone {
        ours,
        before: Vec::new(),
    };
    if before == Some(device) {
        return Ok(made);
    }
    write(SYSTEM, address(DEFAULT_INPUT, GLOBAL, MAIN), &device)?;
    made.before
        .extend(before.and_then(uid_of).map(|before| (0, before)));
    Ok(made)
}

/// Puts the default microphone back as it was before [`make_default_microphone`], if ours is still the default (one
/// the person chose since stays); returns how many roles went back (0 or 1).
pub fn put_back_default_microphone(made: &DefaultMicrophone) -> Result<usize, String> {
    let Some((_, before)) = made.before.first() else {
        return Ok(0);
    };
    let now = default_device(INPUT)
        .ok()
        .and_then(|(device, _)| uid_of(device));
    if now.as_deref() != Some(made.ours.as_str()) {
        return Ok(0);
    }
    let device = device_by_uid(before).ok_or_else(|| format!("no microphone {before}"))?;
    write(SYSTEM, address(DEFAULT_INPUT, GLOBAL, MAIN), &device).map(|()| 1)
}

/// Who records: macOS says only whether a device records somewhere, not who (so a program's name is empty), and on
/// other microphones not even that reliably for people (Siri and the system listen there too), so only ours is told.
pub fn microphone_users(ours: &str) -> Result<MicrophoneUsers, String> {
    let (device, _) = find(ours, INPUT)?;
    let running = read::<u32>(device, address(RUNNING_SOMEWHERE, GLOBAL, MAIN)).unwrap_or(0) != 0;
    Ok(MicrophoneUsers {
        listening: if running {
            vec![String::new()]
        } else {
            Vec::new()
        },
        elsewhere: Vec::new(),
    })
}

/// The format of our samples: 32-bit float, interleaved.
fn float_format(rate: f64, channels: u32) -> AudioStreamBasicDescription {
    const LINEAR_PCM: u32 = code(b"lpcm");
    const FLOAT_PACKED: u32 = 0x1 | 0x8;
    AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: LINEAR_PCM,
        mFormatFlags: FLOAT_PACKED,
        mBytesPerPacket: 4 * channels,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4 * channels,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

/// What a unit's real-time callback shares with the stream.
struct Shared {
    /// Samples to play, or recorded (at the device's rate).
    ring: Mutex<Ring>,
    /// An input unit (set once made), for its callback to fetch what was recorded.
    unit: AtomicPtr<c_void>,
    /// Room for one callback's recording (made once: the callback must not allocate).
    recorded: Mutex<Vec<f32>>,
    /// The channels an input unit records (1 or 2).
    channels: u32,
    /// Frames the device asked a playback unit for (for reports: whether the device plays at all).
    pulled: AtomicU64,
}

/// An output unit, playing or recording.
struct Unit {
    unit: AudioUnit,
    shared: Arc<Shared>,
    /// The device it is bound to (None: the default output, followed by the unit itself).
    device: Option<AudioObjectID>,
    /// When the device was last seen alive.
    checked: Mutex<Instant>,
}

impl Unit {
    /// A new output unit of this subtype ('def ': the default output; 'ahal': the HAL's, for any device).
    fn new(
        subtype: u32,
        shared: Arc<Shared>,
        device: Option<AudioObjectID>,
    ) -> Result<Unit, String> {
        let description = AudioComponentDescription {
            componentType: code(b"auou"),
            componentSubType: subtype,
            componentManufacturer: code(b"appl"),
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let component =
            unsafe { AudioComponentFindNext(std::ptr::null_mut(), NonNull::from(&description)) };
        if component.is_null() {
            return Err("no output audio unit".into());
        }
        let mut unit: AudioUnit = std::ptr::null_mut();
        check(
            unsafe { AudioComponentInstanceNew(component, NonNull::from(&mut unit)) },
            "audio unit",
        )?;
        Ok(Unit {
            unit,
            shared,
            device,
            checked: Mutex::new(Instant::now()),
        })
    }

    fn set<T>(&self, property: u32, scope: u32, element: u32, value: &T) -> Result<(), String> {
        check(
            unsafe {
                AudioUnitSetProperty(
                    self.unit,
                    property,
                    scope,
                    element,
                    (value as *const T).cast(),
                    size_of::<T>() as u32,
                )
            },
            "audio unit property",
        )
    }

    /// A property of plain data, for which all zeros is a value.
    fn get<T: Copy>(&self, property: u32, scope: u32, element: u32) -> Option<T> {
        let mut value: T = unsafe { std::mem::zeroed() };
        let mut size = size_of::<T>() as u32;
        let status = unsafe {
            AudioUnitGetProperty(
                self.unit,
                property,
                scope,
                element,
                NonNull::from(&mut value).cast(),
                NonNull::from(&mut size),
            )
        };
        (status == 0).then_some(value)
    }

    fn start(&self) -> Result<(), String> {
        check(
            unsafe { AudioUnitInitialize(self.unit) },
            "audio unit start",
        )?;
        check(
            unsafe { AudioOutputUnitStart(self.unit) },
            "audio unit start",
        )
    }

    /// An error once the bound device went away (unplugged), checked once a second.
    fn alive(&self) -> Result<(), String> {
        let Some(device) = self.device else {
            return Ok(());
        };
        let Ok(mut checked) = self.checked.lock() else {
            return Ok(());
        };
        if checked.elapsed() < ALIVE_CHECK {
            return Ok(());
        }
        *checked = Instant::now();
        match read::<u32>(device, address(ALIVE, GLOBAL, MAIN)) {
            Some(0) | None => Err("the sound device went away".into()),
            Some(_) => Ok(()),
        }
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        // Stopped and gone before the shared state can go: no callback runs after this.
        unsafe {
            AudioOutputUnitStop(self.unit);
            AudioUnitUninitialize(self.unit);
            AudioComponentInstanceDispose(self.unit);
        }
    }
}

fn check(status: i32, what: &str) -> Result<(), String> {
    match status {
        0 => Ok(()),
        error => Err(format!("{what}: CoreAudio error {}", four_cc(error))),
    }
}

/// Playback's real-time callback: the device takes `frames` from the ring, silence where it runs short.
unsafe extern "C-unwind" fn render(
    context: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _time: NonNull<AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> i32 {
    let shared = unsafe { context.cast::<Shared>().as_ref() };
    let Some(list) = (unsafe { data.as_mut() }) else {
        return 0;
    };
    let buffer = &mut list.mBuffers[0];
    if buffer.mData.is_null() {
        return 0;
    }
    let length = (frames as usize * CHANNELS).min(buffer.mDataByteSize as usize / 4);
    shared
        .pulled
        .fetch_add(u64::from(frames), Ordering::Relaxed);
    let out = unsafe { std::slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), length) };
    let taken = match shared.ring.try_lock() {
        Ok(mut ring) => ring.pop_into(out),
        Err(_) => 0,
    };
    out[taken..].fill(0.0);
    0
}

/// Recording's real-time callback: fetches what the device recorded and keeps it in the ring.
unsafe extern "C-unwind" fn recorded(
    context: NonNull<c_void>,
    flags: NonNull<AudioUnitRenderActionFlags>,
    time: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    _data: *mut AudioBufferList,
) -> i32 {
    let shared = unsafe { context.cast::<Shared>().as_ref() };
    let unit: AudioUnit = shared.unit.load(Ordering::Acquire).cast();
    if unit.is_null() {
        return 0;
    }
    let Ok(mut samples) = shared.recorded.try_lock() else {
        return 0;
    };
    let channels = shared.channels as usize;
    let length = frames as usize * channels;
    if length > samples.len() {
        return 0;
    }
    let mut list = AudioBufferList {
        mNumberBuffers: 1,
        mBuffers: [AudioBuffer {
            mNumberChannels: shared.channels,
            mDataByteSize: (length * 4) as u32,
            mData: samples.as_mut_ptr().cast(),
        }],
    };
    let status = unsafe {
        AudioUnitRender(
            unit,
            flags.as_ptr(),
            time,
            bus,
            frames,
            NonNull::from(&mut list),
        )
    };
    if status != 0 {
        return status;
    }
    let Ok(mut ring) = shared.ring.try_lock() else {
        return 0;
    };
    if channels == CHANNELS {
        ring.push_dropping_oldest(&samples[..length]);
    } else {
        for &sample in &samples[..length] {
            ring.push_dropping_oldest(&[sample, sample]);
        }
    }
    0
}

/// Whether this process may record from microphones; asks the person the first time (macOS shows its dialog).
fn microphone_allowed() -> Result<(), String> {
    static ASKED: AtomicBool = AtomicBool::new(false);
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return Ok(());
    };
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => Ok(()),
        AVAuthorizationStatus::NotDetermined => {
            if !ASKED.swap(true, Ordering::Relaxed) {
                let answered = RcBlock::new(|_granted: Bool| {});
                unsafe {
                    AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answered)
                };
            }
            Err("macOS is asking the person at this Mac to allow the microphone".into())
        }
        _ => Err(
            "the microphone is not allowed: System Settings > Privacy & Security > Microphone"
                .into(),
        ),
    }
}

enum Inner {
    Render(Unit),
    Microphone {
        unit: Unit,
        resampler: Mutex<Resampler>,
        raw: Mutex<Vec<f32>>,
    },
    System(SystemSound),
}

pub struct Stream {
    pub name: String,
    default: bool,
    inner: Inner,
}

impl Stream {
    /// What the Mac plays (all of it: ScreenCaptureKit takes the programs' sound, not one device's; `device` is only
    /// named).
    pub fn loopback(device: Option<&str>) -> Result<Stream, String> {
        let sound = SystemSound::start()?;
        Ok(Stream {
            name: match device {
                Some(device) => format!("the Mac's sound (all outputs, not \"{device}\" alone)"),
                None => "the Mac's sound".into(),
            },
            default: true,
            inner: Inner::System(sound),
        })
    }

    pub fn render(device: Option<&str>) -> Result<Stream, String> {
        let (subtype, bound, name) = match device {
            Some(wanted) => {
                let (id, name) = find(wanted, OUTPUT)?;
                (code(b"ahal"), Some(id), name)
            }
            None => (code(b"def "), None, "the default output".to_string()),
        };
        let shared = Arc::new(Shared {
            ring: Mutex::new(Ring::new(BUFFER_FRAMES * CHANNELS)),
            unit: AtomicPtr::new(std::ptr::null_mut()),
            recorded: Mutex::new(Vec::new()),
            channels: CHANNELS as u32,
            pulled: AtomicU64::new(0),
        });
        let unit = Unit::new(subtype, shared.clone(), bound)?;
        if let Some(id) = bound {
            unit.set(CURRENT_DEVICE, UNIT_GLOBAL, 0, &id)?;
        }
        unit.set(
            STREAM_FORMAT,
            UNIT_INPUT,
            0,
            &float_format(f64::from(SAMPLE_RATE), CHANNELS as u32),
        )?;
        let callback = AURenderCallbackStruct {
            inputProc: Some(render),
            inputProcRefCon: Arc::as_ptr(&shared).cast_mut().cast(),
        };
        unit.set(RENDER_CALLBACK, UNIT_INPUT, 0, &callback)?;
        unit.start()?;
        Ok(Stream {
            name,
            default: device.is_none(),
            inner: Inner::Render(unit),
        })
    }

    pub fn microphone(device: Option<&str>) -> Result<Stream, String> {
        microphone_allowed()?;
        let (id, name) = match device {
            Some(wanted) => find(wanted, INPUT)?,
            None => default_device(INPUT)?,
        };
        // The device's own format first, to record at its rate and with its channels (one or two).
        let probe = Unit::new(code(b"ahal"), Arc::new(placeholder()), Some(id))?;
        probe.set(ENABLE_IO, UNIT_INPUT, 1, &1u32)?;
        probe.set(ENABLE_IO, UNIT_OUTPUT, 0, &0u32)?;
        probe.set(CURRENT_DEVICE, UNIT_GLOBAL, 0, &id)?;
        let hardware = probe
            .get::<AudioStreamBasicDescription>(STREAM_FORMAT, UNIT_INPUT, 1)
            .filter(|format| format.mSampleRate > 0.0)
            .ok_or_else(|| format!("{name}: its format unreadable"))?;
        let most = probe
            .get::<u32>(MAXIMUM_FRAMES, UNIT_GLOBAL, 0)
            .unwrap_or(4096)
            .max(4096);
        drop(probe);
        let channels = hardware.mChannelsPerFrame.clamp(1, 2);
        let rate = hardware.mSampleRate;
        let shared = Arc::new(Shared {
            ring: Mutex::new(Ring::new(rate as usize * CHANNELS)),
            unit: AtomicPtr::new(std::ptr::null_mut()),
            recorded: Mutex::new(vec![0.0; most as usize * channels as usize]),
            channels,
            pulled: AtomicU64::new(0),
        });
        let unit = Unit::new(code(b"ahal"), shared.clone(), Some(id))?;
        unit.set(ENABLE_IO, UNIT_INPUT, 1, &1u32)?;
        unit.set(ENABLE_IO, UNIT_OUTPUT, 0, &0u32)?;
        unit.set(CURRENT_DEVICE, UNIT_GLOBAL, 0, &id)?;
        unit.set(STREAM_FORMAT, UNIT_OUTPUT, 1, &float_format(rate, channels))?;
        shared.unit.store(unit.unit.cast(), Ordering::Release);
        let callback = AURenderCallbackStruct {
            inputProc: Some(recorded),
            inputProcRefCon: Arc::as_ptr(&shared).cast_mut().cast(),
        };
        unit.set(INPUT_CALLBACK, UNIT_GLOBAL, 0, &callback)?;
        unit.start()?;
        Ok(Stream {
            name,
            default: device.is_none(),
            inner: Inner::Microphone {
                unit,
                resampler: Mutex::new(Resampler::new(rate, f64::from(SAMPLE_RATE))),
                raw: Mutex::new(Vec::new()),
            },
        })
    }

    /// What came since the last call (interleaved stereo at 48 kHz), at once.
    pub fn read(&self, out: &mut Vec<f32>) -> Result<(), String> {
        out.clear();
        match &self.inner {
            Inner::Render(_) => Err("not a capture stream".into()),
            Inner::System(sound) => sound.read(out),
            Inner::Microphone {
                unit,
                resampler,
                raw,
            } => {
                unit.alive()?;
                let (Ok(mut resampler), Ok(mut raw)) = (resampler.lock(), raw.lock()) else {
                    return Err("the microphone's state broke".into());
                };
                raw.clear();
                if let Ok(mut ring) = unit.shared.ring.lock() {
                    ring.drain_into(&mut raw);
                }
                resampler.process(&raw, out);
                Ok(())
            }
        }
    }

    /// Frames queued and not played yet.
    pub fn padding(&self) -> Result<u32, String> {
        let Inner::Render(unit) = &self.inner else {
            return Err("not a render stream".into());
        };
        unit.alive()?;
        Ok(unit
            .shared
            .ring
            .lock()
            .map_or(0, |ring| ring.len() / CHANNELS) as u32)
    }

    /// Queues as much of `samples` as fits in the 100 ms buffer, at once.
    pub fn write(&self, samples: &[f32]) -> Result<(), String> {
        let Inner::Render(unit) = &self.inner else {
            return Err("not a render stream".into());
        };
        unit.alive()?;
        if let Ok(mut ring) = unit.shared.ring.lock() {
            let fits = samples.len().min(ring.free()) / CHANNELS * CHANNELS;
            ring.push(&samples[..fits]);
        }
        Ok(())
    }

    /// Still on the default device: the default output's unit and the system's sound follow it by themselves; a
    /// microphone opened as the default is opened again when another one becomes the default.
    pub fn is_default(&self) -> bool {
        match &self.inner {
            Inner::Microphone { unit, .. } if self.default => {
                default_device(INPUT).is_ok_and(|(id, _)| Some(id) == unit.device)
            }
            _ => self.default,
        }
    }
}

/// What [`mac_sound_round`] saw: a tone played into an output while the system's sound was captured.
#[derive(Clone, Debug)]
pub struct SoundRound {
    /// The output the tone went to.
    pub output: String,
    /// Frames the output asked for (0: it does not play, or no tone was played from here).
    pub pulled: u64,
    /// What the system's sound stream gave, or why it did not open.
    pub capture: Result<SoundCounts, String>,
}

/// The default output and its state (running, rate), for probes.
pub fn mac_default_output() -> String {
    match default_device(OUTPUT) {
        Ok((id, name)) => {
            let running = read::<u32>(id, address(RUNNING_SOMEWHERE, GLOBAL, MAIN));
            let rate = read::<f64>(id, address(NOMINAL_RATE, GLOBAL, MAIN));
            format!("{name} (running somewhere: {running:?}, rate {rate:?} Hz)")
        }
        Err(error) => error,
    }
}

/// For probes: the system's sound captured for `duration`, while this process plays a 1 kHz tone into `output` (None:
/// the default output) when `tone` (another program may be playing instead), with what the stream gave.
pub fn mac_sound_round(output: Option<&str>, tone: bool, duration: Duration) -> SoundRound {
    // This process's tone is what is to be heard.
    let _own = tone.then(OwnSound::wanted);
    let name = output.unwrap_or("the default output").to_string();
    let render = match tone.then(|| Stream::render(output)).transpose() {
        Ok(stream) => stream,
        Err(error) => {
            return SoundRound {
                output: name,
                pulled: 0,
                capture: Err(format!("no tone: {error}")),
            };
        }
    };
    let sound = SystemSound::start();
    let step = 2.0 * std::f32::consts::PI * crate::TEST_TONE_HZ / SAMPLE_RATE as f32;
    let mut phase = 0f32;
    let mut samples = vec![0f32; crate::FRAME * CHANNELS];
    let mut heard = Vec::new();
    let until = Instant::now() + duration;
    while Instant::now() < until {
        while let Some(render) = &render
            && render
                .padding()
                .is_ok_and(|queued| queued < 3 * crate::FRAME as u32)
        {
            for pair in samples.chunks_mut(CHANNELS) {
                pair.fill(0.25 * phase.sin());
                phase = (phase + step) % (2.0 * std::f32::consts::PI);
            }
            if render.write(&samples).is_err() {
                break;
            }
        }
        if let Ok(sound) = &sound {
            let _ = sound.read(&mut heard);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let pulled = match render.as_ref().map(|render| &render.inner) {
        Some(Inner::Render(unit)) => unit.shared.pulled.load(Ordering::Relaxed),
        _ => 0,
    };
    SoundRound {
        output: render.map_or(name, |render| render.name.clone()),
        pulled,
        capture: sound.map(|sound| sound.report()),
    }
}

/// The shared state of a unit opened only to read its device's format.
fn placeholder() -> Shared {
    Shared {
        ring: Mutex::new(Ring::new(1)),
        unit: AtomicPtr::new(std::ptr::null_mut()),
        recorded: Mutex::new(Vec::new()),
        channels: CHANNELS as u32,
        pulled: AtomicU64::new(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_read_as_their_letters() {
        assert_eq!(four_cc(i32::from_be_bytes(*b"!dev")), "'!dev'");
        assert_eq!(four_cc(-50), "-50");
        assert_eq!(code(b"lnam"), 0x6c6e_616d);
    }
}
