//! WASAPI in shared mode at 48 kHz stereo float: the audio engine converts from and to each device's own format
//! (AUTOCONVERTPCM), so no resampling of our own.
//!
//! The PC's sound is the default output's loopback, except while this process has muted that output (the viewer's
//! "Mute that PC's speakers"): then it is the programs' own sound (process loopback, every process but this one's
//! tree). The loopback of many a muted output is silence, the mute taken before it (a user's report, 2026-12-07: a
//! laptop's Realtek speakers, which report a hardware mute all the same, so that cannot tell; the virtual speakers
//! measured before mute after it); the programs' sound comes before any output's volume and mute.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE,
    EDataFlow, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, implement};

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
    /// The device's id; empty for the programs' sound (no device to follow).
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
    /// What a render device (speakers, headphones) plays; for the default one while this process has it muted, the
    /// programs' sound instead (module doc), or the device's loopback with the reason in its name when Windows has no
    /// process loopback (before Windows 10 2004).
    pub fn loopback(device: Option<&str>) -> Result<Stream, String> {
        let generation = MUTE_GENERATION.load(Ordering::SeqCst);
        if device.is_none() && MUTED_HERE.load(Ordering::SeqCst) {
            match Stream::programs(std::process::id(), false) {
                Ok(mut stream) => {
                    stream.generation = Some(generation);
                    return Ok(stream);
                }
                Err(error) => {
                    let mut stream = Stream::open(device, eRender, true)?;
                    stream.name = format!(
                        "{} (muted here, and the programs' own sound could not be taken: {error})",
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
        let (device, name) = find_device(flow, device)?;
        let id = device_id(&device);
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
fn endpoint_mute(device: Option<&str>, mute: bool) -> Result<bool, String> {
    let (device, name) = find_device(eRender, device)?;
    let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|e| format!("{name}: {}", e.message()))?;
    let before = unsafe { volume.GetMute() }
        .map_err(|e| e.message())?
        .as_bool();
    unsafe { volume.SetMute(mute, std::ptr::null()) }.map_err(|e| e.message())?;
    Ok(before)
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
