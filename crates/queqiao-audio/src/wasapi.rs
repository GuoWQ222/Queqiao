//! WASAPI in shared mode at 48 kHz stereo float: the audio engine converts from and to each device's own format
//! (AUTOCONVERTPCM), so no resampling of our own.
//!
//! The PC's sound is the default output's loopback, except while that output is muted (the viewer's "Mute that PC's
//! speakers", or the person's own mute when the capture opens): then it is the programs' own sound (process loopback,
//! every process but this one's tree). The loopback of many a muted output is silence, the mute taken before it (a
//! user's report, 2026-12-07: a laptop's Realtek speakers, which report a hardware mute all the same, so that cannot
//! tell; the virtual speakers measured before mute after it); the programs' sound comes before any output's volume
//! and mute. Before 2026-12-08 only this process's own mute counted: speakers muted already when the session began
//! (the person's mute, or one an earlier session left on) gave the viewer silence.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName, PKEY_Device_MatchingDeviceId,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, AudioSessionStateActive,
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{
    GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PWSTR, implement, interface,
};

use crate::{DefaultMicrophone, MicrophoneUsers};

use crate::{CHANNELS, SAMPLE_RATE};

/// Whether this process has an output muted (set_mute), and a count of its changes: a loopback opened before a change
/// ends (read fails) so that the capture opens again, from the programs' sound or back from the output.
static MUTED_HERE: AtomicBool = AtomicBool::new(false);
static MUTE_GENERATION: AtomicU32 = AtomicU32::new(0);

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// The device buffer asked for: 100 ms (in 100 ns units).
const BUFFER: i64 = 1_000_000;

/// COM for this thread while alive.
pub struct Com(bool);

impl Com {
    pub fn init() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

enum Client {
    Capture(IAudioCaptureClient),
    Render(IAudioRenderClient),
}

pub struct Stream {
    pub name: String,
    /// Default endpoint to watch, including when playing on a fallback. Empty for process loopback.
    id: String,
    flow: EDataFlow,
    client: IAudioClient,
    service: Client,
    buffer_frames: u32,
    /// The programs' sound: the event its client signals (unused: read polls), closed with the stream.
    event: Option<isize>,
    /// Loopback: MUTE_GENERATION when opened.
    generation: Option<u32>,
}

impl Stream {
    /// What a render device (speakers, headphones) plays; for the default one while it is muted (from here, or by
    /// the person when this opens), the programs' sound instead (module doc), or the device's loopback with the reason
    /// in its name when Windows has no process loopback (before Windows 10 2004).
    pub fn loopback(device: Option<&str>) -> Result<Stream, String> {
        let generation = MUTE_GENERATION.load(Ordering::SeqCst);
        if device.is_none() && (MUTED_HERE.load(Ordering::SeqCst) || default_output_muted()) {
            match Stream::programs(std::process::id(), false) {
                Ok(mut stream) => {
                    stream.generation = Some(generation);
                    return Ok(stream);
                }
                Err(error) => {
                    let mut stream = Stream::open(device, eRender, true)?;
                    stream.name = format!(
                        "{} (muted, and the programs' own sound could not be taken: {error})",
                        stream.name
                    );
                    stream.generation = Some(generation);
                    return Ok(stream);
                }
            }
        }
        let mut stream = Stream::open(device, eRender, true)?;
        stream.generation = Some(generation);
        Ok(stream)
    }

    /// A render device's own loopback, muted here or not (measurements).
    #[cfg(test)]
    pub fn output_loopback(device: Option<&str>) -> Result<Stream, String> {
        Stream::open(device, eRender, true)
    }

    /// The programs' sound as they play it, before any output's volume and mute (process loopback, Windows 10 2004
    /// or newer): all but process `pid`'s tree, or with `only` just that tree.
    pub fn programs(pid: u32, only: bool) -> Result<Stream, String> {
        let name = if only {
            format!("the sound of process {pid}")
        } else {
            "the programs' own sound (this PC's speakers are muted)".to_string()
        };
        let failed = |what: &str, e: windows::core::Error| format!("{what}: {}", e.message());
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: if only {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };
        // The parameters as a VT_BLOB that points at them (never cleared: the blob is not Windows' to free).
        let mut blob = std::mem::ManuallyDrop::new(PROPVARIANT::default());
        unsafe {
            let inner = &mut *blob.Anonymous.Anonymous;
            inner.vt = VT_BLOB;
            inner.Anonymous.blob = BLOB {
                cbSize: std::mem::size_of_val(&params) as u32,
                pBlobData: &params as *const AUDIOCLIENT_ACTIVATION_PARAMS as *mut u8,
            };
        }
        let (done, activated) = mpsc::sync_channel(1);
        let handler: IActivateAudioInterfaceCompletionHandler = Activation(done).into();
        let operation = unsafe {
            ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*blob as *const PROPVARIANT),
                &handler,
            )
        }
        .map_err(|e| failed("process loopback", e))?;
        activated
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "process loopback: not activated within 5 s".to_string())?;
        let mut result = HRESULT(0);
        let mut unknown: Option<IUnknown> = None;
        unsafe { operation.GetActivateResult(&mut result, &mut unknown) }
            .map_err(|e| failed("process loopback", e))?;
        result.ok().map_err(|e| failed("process loopback", e))?;
        let client: IAudioClient = unknown
            .ok_or_else(|| "process loopback: no audio client".to_string())?
            .cast()
            .map_err(|e| failed("process loopback", e))?;
        let format = float_format();
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None) }
            .map_err(|e| failed("process loopback", e))?;
        // Event-driven, as process loopback wants it; the event is set, read polls all the same.
        let event = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| failed("process loopback", e))?;
        let stream_event = Some(event.0 as isize);
        let ready = unsafe { client.SetEventHandle(event) }
            .and_then(|()| unsafe { client.GetService::<IAudioCaptureClient>() })
            .and_then(|capture| unsafe { client.Start() }.map(|()| capture));
        let capture = match ready {
            Ok(capture) => capture,
            Err(error) => {
                let _ = unsafe { CloseHandle(event) };
                return Err(failed("process loopback", error));
            }
        };
        Ok(Stream {
            name,
            id: String::new(),
            flow: eRender,
            client,
            service: Client::Capture(capture),
            buffer_frames: 0,
            event: stream_event,
            generation: None,
        })
    }

    pub fn render(device: Option<&str>) -> Result<Stream, String> {
        Stream::open(device, eRender, false)
    }

    /// What a microphone (a capture device; the default one with None) hears.
    pub fn microphone(device: Option<&str>) -> Result<Stream, String> {
        Stream::open(device, eCapture, false)
    }

    fn open(device: Option<&str>, flow: EDataFlow, loopback: bool) -> Result<Stream, String> {
        let automatic_playback = device.is_none() && flow == eRender && !loopback;
        Self::open_endpoint(
            find_device(flow, device)?,
            flow,
            loopback,
            automatic_playback,
        )
    }

    fn open_endpoint(
        (device, name): (IMMDevice, String),
        flow: EDataFlow,
        loopback: bool,
        automatic_playback: bool,
    ) -> Result<Stream, String> {
        let id = device_id(&device);
        let (device, name) = if automatic_playback && is_vb_cable(&device) {
            let speaker = physical_speaker().ok_or_else(|| {
                format!("Windows selected {name}; waiting for speakers or headphones")
            })?;
            let speaker_name = friendly_name(&speaker);
            (
                speaker,
                format!("{speaker_name} (Windows default is {name})"),
            )
        } else {
            (device, name)
        };
        // A recording (loopback or a microphone) refused to this program though the device is there: said as such
        // (crate::RECORDING_REFUSED), for the session to tell the viewer why the PC's sound does not come.
        let recording = loopback || flow == eCapture;
        let failed = |e: windows::core::Error| {
            if recording && crate::refused_code(e.code().0 as u32) {
                format!("{}: {name}: {}", crate::RECORDING_REFUSED, e.message())
            } else {
                format!("{name}: {}", e.message())
            }
        };
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(failed)?;
        let format = float_format();
        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None) }
            .map_err(failed)?;
        let buffer_frames =
            unsafe { client.GetBufferSize() }.map_err(|e| format!("{name}: {}", e.message()))?;
        let service = if loopback || flow == eCapture {
            Client::Capture(
                unsafe { client.GetService() }.map_err(|e| format!("{name}: {}", e.message()))?,
            )
        } else {
            Client::Render(
                unsafe { client.GetService() }.map_err(|e| format!("{name}: {}", e.message()))?,
            )
        };
        unsafe { client.Start() }.map_err(|e| format!("{name}: {}", e.message()))?;
        Ok(Stream {
            name,
            id,
            flow,
            client,
            service,
            buffer_frames,
            event: None,
            generation: None,
        })
    }

    /// Loopback: everything captured since the last call, interleaved (empty while nothing plays).
    pub fn read(&self, out: &mut Vec<f32>) -> Result<(), String> {
        out.clear();
        let Client::Capture(capture) = &self.service else {
            return Err("not a capture stream".into());
        };
        if self
            .generation
            .is_some_and(|generation| generation != MUTE_GENERATION.load(Ordering::SeqCst))
        {
            return Err("the sound moved (this PC's speakers muted or back)".into());
        }
        loop {
            let size = unsafe { capture.GetNextPacketSize() }.map_err(|e| e.message())?;
            if size == 0 {
                return Ok(());
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                .map_err(|e| e.message())?;
            let count = frames as usize * CHANNELS;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.resize(out.len() + count, 0.0);
            } else {
                out.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(data as *const f32, count)
                });
            }
            unsafe { capture.ReleaseBuffer(frames) }.map_err(|e| e.message())?;
        }
    }

    /// Frames queued at the device and not yet played.
    pub fn padding(&self) -> Result<u32, String> {
        unsafe { self.client.GetCurrentPadding() }.map_err(|e| e.message())
    }

    /// Render: queues interleaved samples (as many as fit).
    pub fn write(&self, samples: &[f32]) -> Result<(), String> {
        let Client::Render(render) = &self.service else {
            return Err("not a render stream".into());
        };
        let free = self.buffer_frames.saturating_sub(self.padding()?);
        let frames = ((samples.len() / CHANNELS) as u32).min(free);
        if frames == 0 {
            return Ok(());
        }
        let data = unsafe { render.GetBuffer(frames) }.map_err(|e| e.message())?;
        let count = frames as usize * CHANNELS;
        unsafe { std::ptr::copy_nonoverlapping(samples.as_ptr(), data as *mut f32, count) };
        unsafe { render.ReleaseBuffer(frames, 0) }.map_err(|e| e.message())
    }

    /// Whether this is still the default device of its kind (render or capture); the programs' sound always is.
    pub fn is_default(&self) -> bool {
        if self.id.is_empty() {
            return true;
        }
        enumerator()
            .and_then(|enumerator| {
                unsafe { enumerator.GetDefaultAudioEndpoint(self.flow, eConsole) }
                    .map_err(|e| e.message())
            })
            .is_ok_and(|device| device_id(&device) == self.id)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
        if let Some(event) = self.event {
            let _ = unsafe { CloseHandle(HANDLE(event as *mut _)) };
        }
    }
}

/// ActivateAudioInterfaceAsync's completion: tells the waiting thread.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activation(mpsc::SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activation_Impl {
    fn ActivateCompleted(
        &self,
        _operation: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

fn float_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 4 * CHANNELS as u32,
        nBlockAlign: 4 * CHANNELS as u16,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// Mutes or unmutes a render device (the default one with None) for a session; returns whether it was muted before.
/// While muted from here, a capture of the default output takes the programs' sound (module doc).
pub fn set_mute(device: Option<&str>, mute: bool) -> Result<bool, String> {
    let before = endpoint_mute(device, mute)?;
    muted_here(mute);
    Ok(before)
}

/// Ends a session's mute: the output back to `muted`, how it was before the session muted it.
pub fn restore_mute(device: Option<&str>, muted: bool) -> Result<(), String> {
    let result = endpoint_mute(device, muted).map(|_| ());
    muted_here(false);
    result
}

/// The output's mute switch; returns whether it was on before.
pub(crate) fn endpoint_mute(device: Option<&str>, mute: bool) -> Result<bool, String> {
    let volume = endpoint_volume(device)?;
    let before = unsafe { volume.GetMute() }
        .map_err(|e| e.message())?
        .as_bool();
    unsafe { volume.SetMute(mute, std::ptr::null()) }.map_err(|e| e.message())?;
    Ok(before)
}

fn endpoint_volume(device: Option<&str>) -> Result<IAudioEndpointVolume, String> {
    let (device, name) = find_device(eRender, device)?;
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| format!("{name}: {}", e.message()))
}

/// Whether the default output's mute switch is on now (false when that cannot be read).
fn default_output_muted() -> bool {
    endpoint_volume(None)
        .and_then(|volume| unsafe { volume.GetMute() }.map_err(|e| e.message()))
        .is_ok_and(|muted| muted.as_bool())
}

/// Which output `device` is (the default one with None), the same in every session and after a restart: its endpoint
/// id.
pub fn output_key(device: Option<&str>) -> Result<String, String> {
    let _com = Com::init();
    let (device, name) = find_device(eRender, device)?;
    let id = device_id(&device);
    if id.is_empty() {
        return Err(format!("{name}: no endpoint id"));
    }
    Ok(id)
}

fn muted_here(on: bool) {
    if MUTED_HERE.swap(on, Ordering::SeqCst) != on {
        MUTE_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
}

/// Ends a session's mute but leaves the speakers muted: the mute switch, which the session's mute already is (the
/// person's volume control undoes it).
pub fn leave_muted(device: Option<&str>) -> Result<(), String> {
    restore_mute(device, true)
}

fn enumerator() -> Result<IMMDeviceEnumerator, String> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| e.message())
}

/// The names of the active render devices (speakers, headphones, virtual devices).
pub fn render_devices() -> Vec<String> {
    devices(eRender)
}

/// The names of the active capture devices (microphones, virtual microphones).
pub fn capture_devices() -> Vec<String> {
    devices(eCapture)
}

fn devices(flow: EDataFlow) -> Vec<String> {
    let _com = Com::init();
    let Ok(enumerator) = enumerator() else {
        return Vec::new();
    };
    let Ok(devices) = (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }) else {
        return Vec::new();
    };
    let count = unsafe { devices.GetCount() }.unwrap_or(0);
    (0..count)
        .filter_map(|index| unsafe { devices.Item(index) }.ok())
        .map(|device| friendly_name(&device))
        .collect()
}

/// The device of `flow` (render or capture) whose name contains `wanted` (any case), or the default one.
fn find_device(flow: EDataFlow, wanted: Option<&str>) -> Result<(IMMDevice, String), String> {
    let enumerator = enumerator()?;
    let Some(wanted) = wanted else {
        let device =
            unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.map_err(|e| {
                if flow == eCapture {
                    format!("no microphone ({})", e.message())
                } else {
                    format!("no speakers or headphones ({})", e.message())
                }
            })?;
        let name = friendly_name(&device);
        return Ok((device, name));
    };
    let devices = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        .map_err(|e| e.message())?;
    let count = unsafe { devices.GetCount() }.map_err(|e| e.message())?;
    let wanted_lower = wanted.to_lowercase();
    for index in 0..count {
        let device = unsafe { devices.Item(index) }.map_err(|e| e.message())?;
        let name = friendly_name(&device);
        if name.to_lowercase().contains(&wanted_lower) {
            return Ok((device, name));
        }
    }
    Err(format!("no active sound device named like \"{wanted}\""))
}

fn friendly_name(device: &IMMDevice) -> String {
    unsafe { device.OpenPropertyStore(STGM_READ) }
        .and_then(|store| unsafe { store.GetValue(&PKEY_Device_FriendlyName) })
        .map(|value| value.to_string())
        .unwrap_or_else(|_| "unnamed sound device".into())
}

/// Both render pins of the bundled VB-CABLE report this hardware ID, even after a rename.
fn is_vb_cable(device: &IMMDevice) -> bool {
    unsafe { device.OpenPropertyStore(STGM_READ) }
        .and_then(|store| unsafe { store.GetValue(&PKEY_Device_MatchingDeviceId) })
        .is_ok_and(|id| id.to_string().eq_ignore_ascii_case("VBAudioVACWDM"))
}

/// A software cable can also describe itself as speakers. Check the adapter enumerator first.
fn physical_speaker() -> Option<IMMDevice> {
    use windows::Win32::Media::Audio::{
        Headphones, Headset, PKEY_AudioEndpoint_FormFactor, Speakers,
    };
    let enumerator = enumerator().ok()?;
    let devices = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }.ok()?;
    let rank = |device: &IMMDevice| -> Option<bool> {
        let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
        let bus = unsafe { store.GetValue(&PKEY_Device_EnumeratorName) }
            .ok()?
            .to_string();
        if ![
            "USB",
            "HDAUDIO",
            "INTELAUDIO",
            "BTHENUM",
            "BTHHFENUM",
            "BTHA2DP",
            "BTHLEDEVICE",
            "BTHLEAUDIO",
            "PCI",
            "ACPI",
        ]
        .iter()
        .any(|name| bus.eq_ignore_ascii_case(name))
        {
            return None;
        }
        let form = unsafe { store.GetValue(&PKEY_AudioEndpoint_FormFactor) }
            .ok()
            .and_then(|value| u32::try_from(&value).ok());
        Some(
            [Speakers, Headphones, Headset]
                .iter()
                .all(|kind| Some(kind.0 as u32) != form),
        )
    };
    for role in [eMultimedia, eCommunications] {
        if let Ok(device) = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) }
            && rank(&device).is_some()
        {
            return Some(device);
        }
    }
    (0..unsafe { devices.GetCount() }.ok()?)
        .filter_map(|index| unsafe { devices.Item(index) }.ok())
        .filter_map(|device| Some((rank(&device)?, device)))
        .min_by_key(|(other, _)| *other)
        .map(|(_, device)| device)
}

#[cfg(test)]
#[test]
#[ignore = "requires an active VB-CABLE render endpoint and a physical audio output"]
fn vb_cable_and_physical_fallback_have_distinct_endpoint_ids() {
    let _com = Com::init();
    let (cable, name) = find_device(eRender, Some("VB-Audio Virtual Cable")).unwrap();
    assert!(is_vb_cable(&cable));
    let speaker = physical_speaker().expect("an active physical output");
    assert!(!is_vb_cable(&speaker));
    assert_ne!(device_id(&speaker), device_id(&cable));

    // Give the normal open path an actual cable as its default without changing Windows settings.
    let stream =
        Stream::open_endpoint((cable.clone(), name.clone()), eRender, false, true).unwrap();
    assert_eq!(stream.id, device_id(&cable));
    assert!(stream.name.starts_with(&friendly_name(&speaker)));
    stream.write(&[0.0; 960]).unwrap();
    println!("Automatic playback: {}", stream.name);
    let pinned = Stream::render(Some(&name)).unwrap();
    assert_eq!(pinned.id, device_id(&cable));
    assert_eq!(pinned.name, name);
    pinned.write(&[0.0; 960]).unwrap();
}

fn device_id(device: &IMMDevice) -> String {
    match unsafe { device.GetId() } {
        Ok(id) => {
            let text = unsafe { id.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(id.0 as *const _)) };
            text
        }
        Err(_) => String::new(),
    }
}

// The viewer's microphone as this PC's default microphone, and who records (microphone_use.rs).

/// Windows' audio policy: the interface its own sound settings choose a default device with. It is in no SDK header
/// (its place and methods have been the same since Windows 7, as every program that sets a default device uses it).
/// Only `SetDefaultEndpoint` is called; the others hold their places in it.
// Its methods keep Windows' names (as the SDK's interfaces do); only SetDefaultEndpoint is called, the others keep
// their places.
#[allow(non_snake_case, dead_code)]
mod policy {
    use super::{ERole, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, WAVEFORMATEX, interface};

    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut WAVEFORMATEX) -> HRESULT;
        fn GetDeviceFormat(
            &self,
            device: PCWSTR,
            default: i32,
            format: *mut *mut WAVEFORMATEX,
        ) -> HRESULT;
        fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(
            &self,
            device: PCWSTR,
            endpoint: *const WAVEFORMATEX,
            mix: *const WAVEFORMATEX,
        ) -> HRESULT;
        fn GetProcessingPeriod(
            &self,
            device: PCWSTR,
            default: i32,
            period: *mut i64,
            minimum: *mut i64,
        ) -> HRESULT;
        fn SetProcessingPeriod(&self, device: PCWSTR, period: *const i64) -> HRESULT;
        fn GetShareMode(&self, device: PCWSTR, mode: *mut std::ffi::c_void) -> HRESULT;
        fn SetShareMode(&self, device: PCWSTR, mode: *const std::ffi::c_void) -> HRESULT;
        fn GetPropertyValue(
            &self,
            device: PCWSTR,
            effects: i32,
            key: *const std::ffi::c_void,
            value: *mut std::ffi::c_void,
        ) -> HRESULT;
        fn SetPropertyValue(
            &self,
            device: PCWSTR,
            effects: i32,
            key: *const std::ffi::c_void,
            value: *const std::ffi::c_void,
        ) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
    }
}
use policy::IPolicyConfig;

/// The class that gives `IPolicyConfig`.
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Windows keeps a default microphone for each role: programs in general, media, and calls (Teams, Zoom, WeChat
/// often take the one for calls). The index is the role's number in a `DefaultMicrophone`.
const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

fn policy_config() -> Result<IPolicyConfig, String> {
    unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }.map_err(|e| {
        format!(
            "Windows' default devices cannot be changed ({})",
            e.message()
        )
    })
}

fn set_default(policy: &IPolicyConfig, id: &str, role: ERole) -> Result<(), String> {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { policy.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role) }
        .ok()
        .map_err(|e| e.message())
}

fn default_capture_id(enumerator: &IMMDeviceEnumerator, role: ERole) -> Option<String> {
    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, role) }
        .ok()
        .map(|device| device_id(&device))
}

/// Makes the microphone `name` (the virtual microphone) this PC's default microphone in each of Windows' roles;
/// returns what it changed, to put back. Nothing is left half done: on a failure the roles already changed go back.
pub fn make_default_microphone(name: &str) -> Result<DefaultMicrophone, String> {
    let _com = Com::init();
    let (device, found) = find_device(eCapture, Some(name))?;
    let ours = device_id(&device);
    let enumerator = enumerator()?;
    let policy = policy_config()?;
    let mut made = DefaultMicrophone {
        ours: ours.clone(),
        before: Vec::new(),
    };
    // Every role's default read before any is changed: Windows moves the multimedia role along with the console one
    // (seen on Windows 11, 2026-12-07), which read after it would already be ours and never go back.
    let before: Vec<Option<String>> = ROLES
        .iter()
        .map(|role| default_capture_id(&enumerator, *role))
        .collect();
    for (index, (role, before)) in ROLES.into_iter().zip(before).enumerate() {
        if before.as_deref() == Some(ours.as_str()) {
            continue;
        }
        // A role without a default before (no microphone at all) has nothing to go back to.
        if let Some(before) = before {
            made.before.push((index as u8, before));
        }
        if let Err(error) = set_default(&policy, &ours, role) {
            let _ = put_back_default_microphone(&made);
            return Err(format!("{found}: {error}"));
        }
    }
    Ok(made)
}

/// Puts back what [`make_default_microphone`] changed, in each role where the virtual microphone is still the default
/// (a microphone the person chose since stays); returns how many roles went back.
pub fn put_back_default_microphone(made: &DefaultMicrophone) -> Result<usize, String> {
    let _com = Com::init();
    let enumerator = enumerator()?;
    let policy = policy_config()?;
    let mut back = 0;
    let mut failed = None;
    for (index, before) in &made.before {
        let Some(&role) = ROLES.get(usize::from(*index)) else {
            continue;
        };
        if default_capture_id(&enumerator, role).as_deref() != Some(made.ours.as_str()) {
            continue;
        }
        match set_default(&policy, before, role) {
            Ok(()) => back += 1,
            Err(error) => failed = Some(error),
        }
    }
    match failed {
        Some(error) if back == 0 => Err(error),
        _ => Ok(back),
    }
}

/// The programs recording now, other than this one: on the microphone named like `ours` (the virtual microphone),
/// and on each other microphone. Windows keeps an audio session for each program on each device (its volume mixer
/// shows those of the speakers); an active one on a microphone is a program recording there.
pub fn microphone_users(ours: &str) -> Result<MicrophoneUsers, String> {
    let _com = Com::init();
    let enumerator = enumerator()?;
    let devices = unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
        .map_err(|e| e.message())?;
    let count = unsafe { devices.GetCount() }.map_err(|e| e.message())?;
    let own = std::process::id();
    let ours = ours.to_lowercase();
    let mut users = MicrophoneUsers::default();
    for index in 0..count {
        let Ok(device) = (unsafe { devices.Item(index) }) else {
            continue;
        };
        let name = friendly_name(&device);
        let Ok(manager) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
        else {
            continue;
        };
        let Ok(sessions) = (unsafe { manager.GetSessionEnumerator() }) else {
            continue;
        };
        for at in 0..unsafe { sessions.GetCount() }.unwrap_or(0) {
            let Ok(session) = (unsafe { sessions.GetSession(at) }) else {
                continue;
            };
            if unsafe { session.GetState() }.ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let Ok(session) = session.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = unsafe { session.GetProcessId() }.unwrap_or(0);
            if pid == 0 || pid == own {
                continue;
            }
            let program = program_name(&session, pid);
            if name.to_lowercase().contains(&ours) {
                users.listening.push(program);
            } else {
                users.elsewhere.push((program, name.clone()));
            }
        }
    }
    Ok(users)
}

/// A program's name for people: the one its sound session gives, else its file's name without ".exe".
fn program_name(session: &IAudioSessionControl2, pid: u32) -> String {
    if let Ok(name) = unsafe { session.GetDisplayName() } {
        let text = unsafe { name.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
        // "@%SystemRoot%\..." points at a resource string: no name to show.
        if !text.trim().is_empty() && !text.starts_with('@') {
            return text;
        }
    }
    process_file_name(pid).unwrap_or_else(|| format!("process {pid}"))
}

fn process_file_name(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut path = [0u16; 1024];
    let mut size = path.len() as u32;
    let found = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut size,
        )
    };
    unsafe {
        let _ = CloseHandle(process);
    }
    found.ok()?;
    let path = String::from_utf16_lossy(&path[..size as usize]);
    let file = path.rsplit('\\').next()?;
    let stem = match file.len().checked_sub(4) {
        Some(at) if file.is_char_boundary(at) && file[at..].eq_ignore_ascii_case(".exe") => {
            &file[..at]
        }
        _ => file,
    };
    Some(stem.to_string())
}

/// Run by hand on a Windows PC with two microphones (it changes the default microphone for a few seconds):
/// `QQ_PROBE_MIC=<part of the virtual one's name> cargo test -p queqiao-audio --lib -- --ignored --exact
/// wasapi::default_microphone_probe::the_default_microphone_switches_and_recorders_are_seen --nocapture`. The other
/// microphone is the default one before it. Recorders are this test program again, in processes of their own.
#[cfg(test)]
mod default_microphone_probe {
    use super::{
        Com, ROLES, default_capture_id, enumerator, make_default_microphone, microphone_users,
        put_back_default_microphone,
    };
    use crate::MicrophoneUsers;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};
    use windows::Win32::Media::Audio::{eCapture, eConsole};

    fn defaults() -> Vec<Option<String>> {
        let _com = Com::init();
        let enumerator = enumerator().expect("no device enumerator");
        ROLES
            .iter()
            .map(|role| default_capture_id(&enumerator, *role))
            .collect()
    }

    /// This test program recording `microphone` (empty: the default one, followed) for `seconds`.
    fn recorder(microphone: &str, seconds: u64) -> Child {
        Command::new(std::env::current_exe().expect("no test program"))
            .args([
                "--ignored",
                "--exact",
                "wasapi::default_microphone_probe::records_for_the_probe",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("QQ_PROBE_CHILD_MIC", microphone)
            .env("QQ_PROBE_CHILD_SECONDS", seconds.to_string())
            .spawn()
            .expect("no recorder")
    }

    fn users_until(ours: &str, done: impl Fn(&MicrophoneUsers) -> bool) -> MicrophoneUsers {
        let started = Instant::now();
        loop {
            let users = microphone_users(ours).expect("who records: failed");
            if done(&users) || started.elapsed() > Duration::from_secs(8) {
                return users;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    #[test]
    #[ignore]
    fn the_default_microphone_switches_and_recorders_are_seen() {
        let ours =
            std::env::var("QQ_PROBE_MIC").expect("QQ_PROBE_MIC names the virtual microphone");
        let before = defaults();
        let other = {
            let _com = Com::init();
            let device = unsafe {
                enumerator()
                    .expect("no device enumerator")
                    .GetDefaultAudioEndpoint(eCapture, eConsole)
            }
            .expect("no default microphone");
            super::friendly_name(&device)
        };
        println!("defaults before: {before:?} (\"{other}\")");
        assert!(
            !other.to_lowercase().contains(&ours.to_lowercase()),
            "the virtual microphone is the default already"
        );
        // A program recording on the other microphone, opened before the switch: it keeps that one.
        let mut first = recorder(&other, 14);
        let users = users_until(&ours, |users| !users.elsewhere.is_empty());
        println!("before the switch: {users:?}");
        let found_elsewhere = !users.elsewhere.is_empty();
        let made = make_default_microphone(&ours).expect("not made the default");
        println!("made: {made:?}");
        let after = defaults();
        println!("defaults after: {after:?}");
        let all_ours = after
            .iter()
            .all(|id| id.as_deref() == Some(made.ours.as_str()));
        let again_empty = make_default_microphone(&ours).is_ok_and(|again| again.is_empty());
        let every_role = made.before.len() == before.iter().flatten().count();
        // A program opened after it, on the default: it records on ours.
        let mut second = recorder("", 5);
        let users = users_until(&ours, |users| !users.listening.is_empty());
        println!("after the switch: {users:?}");
        let _ = second.wait();
        let _ = first.wait();
        let back = put_back_default_microphone(&made);
        let now = defaults();
        println!("put back: {back:?}; defaults now: {now:?}");
        let gone = users_until(&ours, |users| {
            users.listening.is_empty() && users.elsewhere.is_empty()
        });
        println!("after the recorders ended: {gone:?}");
        assert!(
            found_elsewhere,
            "the recorder on the other microphone was not seen"
        );
        assert!(all_ours, "not the default in every role");
        assert!(again_empty, "made the default twice");
        assert!(every_role, "a role's default before it not kept");
        assert!(!users.listening.is_empty(), "no recorder seen on ours");
        assert!(
            !users.elsewhere.is_empty(),
            "the first recorder moved to ours"
        );
        assert_eq!(now, before, "not put back");
        println!("PROBE_PASS");
    }

    /// The recorder of the probe (does nothing when not started by it).
    #[test]
    #[ignore]
    fn records_for_the_probe() {
        let Ok(microphone) = std::env::var("QQ_PROBE_CHILD_MIC") else {
            return;
        };
        let seconds = std::env::var("QQ_PROBE_CHILD_SECONDS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(5);
        let capture = crate::Capture::from_source(
            crate::Source::Microphone((!microphone.is_empty()).then_some(microphone)),
            Box::new(|_, _| {}),
        );
        std::thread::sleep(Duration::from_secs(seconds));
        println!("recorder: {:?}", capture.stats());
    }
}
