//! Windows video decoding and GPU handoff. Decoder objects (including Media Foundation COM
//! objects) are opened, used and destroyed on their owning worker. The window only polls results.

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use queqiao_capture::{Context, Device};
use queqiao_codec::{DecodedFrame, DecoderChoice, H264Decoder};
use queqiao_core::protocol::VideoCodec;
use windows::Win32::Foundation::{E_FAIL, S_OK, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface, Result};

pub(crate) const DECODE_DEADLINE: Duration = Duration::from_secs(1);
const SURFACES: usize = 4;

pub(crate) struct DecodeReport {
    pub(crate) pictures: Vec<Picture>,
    pub(crate) result: Result<()>,
    pub(crate) elapsed: Duration,
    pub(crate) skipped_pictures: usize,
    pub(crate) decoder: Option<DecoderInfo>,
}

#[derive(Clone)]
pub(crate) struct DecoderInfo {
    name: String,
    hardware: bool,
}

struct DecodeJob {
    data: Arc<[u8]>,
    time: i64,
    done: mpsc::SyncSender<DecodeReport>,
}

pub(crate) struct Decoder {
    jobs: mpsc::SyncSender<DecodeJob>,
    opening: mpsc::Receiver<Result<DecoderInfo>>,
    info: DecoderInfo,
    ready: bool,
}

impl Decoder {
    pub(crate) fn with_codec(
        codec: VideoCodec,
        device: &Device,
        choice: DecoderChoice,
    ) -> Result<Self> {
        let device = device.clone();
        let (jobs, input) = mpsc::sync_channel::<DecodeJob>(1);
        let (ready, opening) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("queqiao-decode".into())
            .spawn(move || {
                let _com = Com::initialize();
                let opened = DecodePath::open(codec, device, choice);
                let mut path = match opened {
                    Ok(path) => {
                        if ready.send(Ok(path.info())).is_err() {
                            return;
                        }
                        path
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.clone()));
                        if let Ok(job) = input.recv() {
                            let _ = job.done.send(DecodeReport {
                                pictures: Vec::new(),
                                result: Err(error),
                                elapsed: Duration::ZERO,
                                skipped_pictures: 0,
                                decoder: None,
                            });
                        }
                        return;
                    }
                };
                drop(ready);
                while let Ok(job) = input.recv() {
                    let _ = job.done.send(path.decode(&job.data, job.time));
                }
            })
            .map_err(|e| Error::new(E_FAIL, format!("start decoder: {e}")))?;
        Ok(Self {
            jobs,
            opening,
            ready: false,
            info: DecoderInfo {
                name: format!("{} decoder (opening)", codec.name()),
                hardware: choice != DecoderChoice::Software,
            },
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.info.name
    }

    pub(crate) fn is_hardware(&self) -> bool {
        self.info.hardware
    }

    pub(crate) fn opened(&self) -> Option<Result<DecoderInfo>> {
        self.opening.try_recv().ok()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.ready
    }

    pub(crate) fn update(&mut self, info: DecoderInfo) {
        self.info = info;
        self.ready = true;
    }

    pub(crate) fn wait_until_open(&mut self, timeout: Duration) -> Result<()> {
        let info = self
            .opening
            .recv_timeout(timeout)
            .map_err(|error| Error::new(E_FAIL, format!("opening decoder: {error}")))??;
        self.update(info);
        Ok(())
    }

    pub(crate) fn submit(
        &self,
        data: Arc<[u8]>,
        time: i64,
    ) -> Result<mpsc::Receiver<DecodeReport>> {
        let (done, output) = mpsc::sync_channel(1);
        self.jobs
            .try_send(DecodeJob { data, time, done })
            .map_err(|_| Error::new(E_FAIL, "decoder cannot accept a picture"))?;
        Ok(output)
    }
}

struct Com(bool);

impl Com {
    fn initialize() -> Self {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

struct DecodePath {
    decoder: H264Decoder,
    surfaces: Transfer,
}

impl DecodePath {
    fn open(codec: VideoCodec, render: Device, choice: DecoderChoice) -> Result<Self> {
        let (device, context) = separate_device(&render)?;
        let decoder = H264Decoder::with_codec(codec, &device, &context, choice)?;
        Ok(Self {
            decoder,
            surfaces: Transfer::new(device, context, render),
        })
    }

    fn info(&self) -> DecoderInfo {
        DecoderInfo {
            name: self.decoder.name().to_owned(),
            hardware: self.decoder.is_hardware(),
        }
    }

    fn decode(&mut self, data: &[u8], time: i64) -> DecodeReport {
        let started = Instant::now();
        let hardware = self.decoder.is_hardware();
        let mut decoded = Vec::new();
        let mut pictures = Vec::new();
        let result = self
            .decoder
            .decode(data, time, &mut decoded)
            .and_then(|()| {
                for frame in &decoded {
                    if let Some(picture) = self.surfaces.copy(frame)? {
                        pictures.push(picture);
                    }
                }
                Ok(())
            });
        let skipped_pictures = decoded.len().saturating_sub(pictures.len());
        DecodeReport {
            pictures,
            result,
            elapsed: started.elapsed(),
            skipped_pictures,
            decoder: (hardware != self.decoder.is_hardware()).then(|| self.info()),
        }
    }
}

fn separate_device(render: &Device) -> Result<(Device, Context)> {
    let adapter = unsafe { render.cast::<IDXGIDevice>()?.GetAdapter()? };
    let software = unsafe { adapter.cast::<IDXGIAdapter1>()?.GetDesc1()? }.Flags
        & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32
        != 0;
    let (driver, flags) = if software {
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT)
    } else {
        (
            D3D_DRIVER_TYPE_UNKNOWN,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        )
    };
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            (!software).then_some(&adapter),
            driver,
            Default::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    device
        .zip(context)
        .ok_or_else(|| Error::new(E_FAIL, "missing decoder device"))
}

#[derive(Clone)]
pub(crate) struct Picture {
    pixels: Pixels,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) time: i64,
}

#[derive(Clone)]
enum Pixels {
    Shared(Arc<Surface>),
    Memory(Arc<MemoryPicture>),
}

#[cfg(test)]
impl Picture {
    pub(crate) fn bgra_for_test(width: u32, height: u32, bytes: Vec<u8>) -> Self {
        assert_eq!(bytes.len(), (width * height * 4) as usize);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            MipLevels: 1,
            ArraySize: 1,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let memory = MemoryPicture {
            desc,
            pitch: width * 4,
            bytes,
        };
        Self {
            pixels: Pixels::Memory(Arc::new(memory)),
            width,
            height,
            time: 0,
        }
    }

    pub(crate) fn is_shared(&self) -> bool {
        matches!(self.pixels, Pixels::Shared(_))
    }
}

#[derive(Default)]
pub(crate) struct Upload {
    texture: Option<(Shape, ID3D11Texture2D)>,
}

impl Upload {
    /// The presentation thread submits its read while the shared surface is acquired. Keeping the
    /// picture alive also stops the decoder from reusing this slot for another picture.
    pub(crate) fn read(
        &mut self,
        picture: &Picture,
        device: &Device,
        context: &Context,
        draw: impl FnOnce(&ID3D11Texture2D) -> Result<()>,
    ) -> Result<bool> {
        match &picture.pixels {
            Pixels::Shared(surface) => access(&surface.read_lock, || draw(&surface.read)),
            Pixels::Memory(memory) => {
                let shape = Shape::from(&memory.desc);
                if self.texture.as_ref().map(|(shape, _)| *shape) != Some(shape) {
                    self.texture = Some((shape, texture(device, &memory.desc)?));
                }
                let (_, texture) = self.texture.as_ref().expect("upload texture");
                unsafe {
                    context.UpdateSubresource(
                        texture,
                        0,
                        None,
                        memory.bytes.as_ptr().cast(),
                        memory.pitch,
                        0,
                    );
                }
                draw(texture)?;
                Ok(true)
            }
        }
    }
}

struct MemoryPicture {
    desc: D3D11_TEXTURE2D_DESC,
    pitch: u32,
    bytes: Vec<u8>,
}

struct Surface {
    write: ID3D11Texture2D,
    read: ID3D11Texture2D,
    write_lock: IDXGIKeyedMutex,
    read_lock: IDXGIKeyedMutex,
}

impl Surface {
    fn new(device: &Device, render: &Device, mut desc: D3D11_TEXTURE2D_DESC) -> Result<Self> {
        desc.MiscFlags =
            (D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX).0 as u32;
        let write = texture(device, &desc)?;
        let resource: IDXGIResource1 = write.cast()?;
        let handle =
            unsafe { resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, None) }?;
        // The imported resource has its own lifetime. Close the NT handle after importing it.
        let _handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        let read: ID3D11Texture2D =
            unsafe { render.cast::<ID3D11Device1>()?.OpenSharedResource1(handle) }?;
        Ok(Self {
            write_lock: write.cast()?,
            read_lock: read.cast()?,
            write,
            read,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape(u32, u32, DXGI_FORMAT);

impl From<&D3D11_TEXTURE2D_DESC> for Shape {
    fn from(desc: &D3D11_TEXTURE2D_DESC) -> Self {
        Self(desc.Width, desc.Height, desc.Format)
    }
}

fn texture(device: &Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    unsafe { device.CreateTexture2D(desc, None, Some(&mut texture)) }?;
    texture.ok_or_else(|| Error::new(E_FAIL, "missing GPU handoff texture"))
}

struct Transfer {
    device: Device,
    context: Context,
    render: Device,
    shape: Option<Shape>,
    surfaces: Vec<Arc<Surface>>,
    staging: Option<ID3D11Texture2D>,
}

impl Transfer {
    fn new(device: Device, context: Context, render: Device) -> Self {
        Self {
            device,
            context,
            render,
            shape: None,
            surfaces: Vec::new(),
            staging: None,
        }
    }

    fn copy(&mut self, frame: &DecodedFrame) -> Result<Option<Picture>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.texture.GetDesc(&mut desc) };
        desc.BindFlags = 0;
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = 0;
        let shape = Shape::from(&desc);
        if self.shape != Some(shape) {
            self.surfaces.clear();
            self.staging = None;
            self.shape = Some(shape);
        }
        let pixels = if let Some(staging) = &self.staging {
            self.readback(frame, desc, staging)?
        } else {
            let Some(shared) = self.copy_shared(frame, desc)? else {
                return Ok(None);
            };
            shared
        };
        Ok(Some(Picture {
            pixels,
            width: frame.width,
            height: frame.height,
            time: frame.time,
        }))
    }

    fn copy_shared(
        &mut self,
        frame: &DecodedFrame,
        desc: D3D11_TEXTURE2D_DESC,
    ) -> Result<Option<Pixels>> {
        let surface = if let Some(slot) = self
            .surfaces
            .iter()
            .find(|slot| Arc::strong_count(slot) == 1)
        {
            slot.clone()
        } else if self.surfaces.len() < SURFACES {
            let slot = match Surface::new(&self.device, &self.render, desc) {
                Ok(slot) => Arc::new(slot),
                Err(_) => {
                    // Some drivers cannot share particular video formats. Keep both GPU contexts
                    // independent and move that format through system memory on those adapters.
                    let staging = texture(
                        &self.device,
                        &D3D11_TEXTURE2D_DESC {
                            Usage: D3D11_USAGE_STAGING,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            ..desc
                        },
                    )?;
                    let picture = self.readback(frame, desc, &staging)?;
                    self.staging = Some(staging);
                    self.surfaces.clear();
                    return Ok(Some(picture));
                }
            };
            self.surfaces.push(slot.clone());
            slot
        } else {
            // Presentation can skip an output while decoding still advances prediction.
            return Ok(None);
        };
        if !access(&surface.write_lock, || {
            unsafe { self.context.CopyResource(&surface.write, &frame.texture) };
            Ok(())
        })? {
            return Ok(None);
        }
        Ok(Some(Pixels::Shared(surface)))
    }

    fn readback(
        &self,
        frame: &DecodedFrame,
        desc: D3D11_TEXTURE2D_DESC,
        staging: &ID3D11Texture2D,
    ) -> Result<Pixels> {
        let height = desc.Height as usize;
        let width = desc.Width as usize;
        let (rows, min_pitch) = match desc.Format {
            DXGI_FORMAT_NV12 => (height + height / 2, width),
            DXGI_FORMAT_P010 | DXGI_FORMAT_P016 => (height + height / 2, width * 2),
            DXGI_FORMAT_AYUV
            | DXGI_FORMAT_Y410
            | DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R10G10B10A2_UNORM => (height, width * 4),
            other => {
                return Err(Error::new(
                    E_FAIL,
                    format!("cannot stage video format {other:?}"),
                ));
            }
        };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(staging, &frame.texture);
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        }
        // The format defines the number of rows. DepthPitch applies to 3D textures.
        let pitch = map.RowPitch as usize;
        let bytes = (!map.pData.is_null() && pitch >= min_pitch).then(|| {
            unsafe { std::slice::from_raw_parts(map.pData.cast(), rows * pitch) }.to_vec()
        });
        unsafe { self.context.Unmap(staging, 0) };
        let bytes = bytes.ok_or_else(|| Error::new(E_FAIL, "incomplete GPU handoff readback"))?;
        Ok(Pixels::Memory(Arc::new(MemoryPicture {
            desc,
            bytes,
            pitch: map.RowPitch,
        })))
    }
}

fn access(lock: &IDXGIKeyedMutex, work: impl FnOnce() -> Result<()>) -> Result<bool> {
    // AcquireSync also returns positive WAIT_TIMEOUT and WAIT_ABANDONED values. Only S_OK
    // grants access, so inspect the raw HRESULT rather than the projection's .ok().
    let hr = unsafe { (lock.vtable().AcquireSync)(lock.as_raw(), 0, 2) };
    if hr.0 == WAIT_TIMEOUT.0 as i32 {
        return Ok(false);
    }
    if hr != S_OK {
        return Err(Error::new(E_FAIL, format!("GPU handoff surface: {hr:?}")));
    }
    struct Held<'a>(Option<&'a IDXGIKeyedMutex>);
    impl Drop for Held<'_> {
        fn drop(&mut self) {
            if let Some(lock) = self.0 {
                let _ = unsafe { lock.ReleaseSync(0) };
            }
        }
    }
    let mut held = Held(Some(lock));
    work()?;
    held.0 = None;
    unsafe { lock.ReleaseSync(0)? };
    Ok(true)
}
