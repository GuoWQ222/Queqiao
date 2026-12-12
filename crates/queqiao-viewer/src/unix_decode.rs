//! Decoder ownership on Linux and macOS. The window submits compressed pictures
//! without waiting for a codec or its GPU driver.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use queqiao_capture::{Context, Device};
use queqiao_codec::{DecodedFrame, DecoderChoice, H264Decoder};
use queqiao_core::protocol::VideoCodec;

pub(crate) const DECODE_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct Picture {
    pub(crate) texture: Arc<Mutex<queqiao_codec::Picture>>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) time: i64,
}

impl From<DecodedFrame> for Picture {
    fn from(frame: DecodedFrame) -> Self {
        Self {
            texture: Arc::new(Mutex::new(frame.texture)),
            width: frame.width,
            height: frame.height,
            time: frame.time,
        }
    }
}

pub(crate) struct DecodeReport {
    pub(crate) pictures: Vec<Picture>,
    pub(crate) result: Result<(), String>,
    pub(crate) elapsed: Duration,
    pub(crate) skipped_pictures: usize,
    pub(crate) decoder: Option<DecoderInfo>,
}

pub(crate) struct DecoderInfo {
    name: String,
    hardware: bool,
}

impl From<&H264Decoder> for DecoderInfo {
    fn from(decoder: &H264Decoder) -> Self {
        Self {
            name: decoder.name().into(),
            hardware: decoder.is_hardware(),
        }
    }
}

struct Job {
    data: Arc<[u8]>,
    time: i64,
    report: mpsc::SyncSender<DecodeReport>,
}

pub(crate) struct Decoder {
    jobs: mpsc::SyncSender<Job>,
    opened: mpsc::Receiver<Result<DecoderInfo, String>>,
    info: DecoderInfo,
    ready: bool,
}

impl Decoder {
    pub(crate) fn with_codec(
        codec: VideoCodec,
        device: &Device,
        choice: DecoderChoice,
    ) -> Result<Self, String> {
        let device = device.clone();
        let (jobs, work) = mpsc::sync_channel::<Job>(1);
        let (ready, opened) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("queqiao-decode".into())
            .spawn(move || {
                let mut decoder = match H264Decoder::with_codec(codec, &device, &Context, choice) {
                    Ok(decoder) => decoder,
                    Err(error) => {
                        let message = error.to_string();
                        let _ = ready.send(Err(message.clone()));
                        if let Ok(job) = work.recv() {
                            let _ = job.report.send(DecodeReport {
                                pictures: Vec::new(),
                                result: Err(message),
                                elapsed: Duration::ZERO,
                                skipped_pictures: 0,
                                decoder: None,
                            });
                        }
                        return;
                    }
                };
                if ready.send(Ok((&decoder).into())).is_err() {
                    return;
                }
                while let Ok(job) = work.recv() {
                    let start = Instant::now();
                    let hardware = decoder.is_hardware();
                    let mut decoded = Vec::new();
                    let result = decoder
                        .decode(&job.data, job.time, &mut decoded)
                        .map_err(|error| error.to_string());
                    let _ = job.report.send(DecodeReport {
                        pictures: decoded.into_iter().map(Picture::from).collect(),
                        result,
                        elapsed: start.elapsed(),
                        skipped_pictures: 0,
                        decoder: (hardware != decoder.is_hardware()).then(|| (&decoder).into()),
                    });
                }
            })
            .map_err(|error| format!("start decoder: {error}"))?;
        Ok(Self {
            jobs,
            opened,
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

    pub(crate) fn is_open(&self) -> bool {
        self.ready
    }

    pub(crate) fn opened(&self) -> Option<Result<DecoderInfo, String>> {
        self.opened.try_recv().ok()
    }

    pub(crate) fn update(&mut self, info: DecoderInfo) {
        self.info = info;
        self.ready = true;
    }

    pub(crate) fn submit(
        &self,
        data: Arc<[u8]>,
        time: i64,
    ) -> Result<mpsc::Receiver<DecodeReport>, String> {
        let (report, output) = mpsc::sync_channel(1);
        self.jobs
            .try_send(Job { data, time, report })
            .map_err(|_| "decoder cannot accept a picture".to_owned())?;
        Ok(output)
    }
}
