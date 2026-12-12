//! X11/EGL and Metal presentation consume the newest decoded picture on a
//! worker. Window event connections and AppKit objects keep their original owners.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use queqiao_capture::{Context, Device};
use queqiao_display::{PresentGeometry, Presenter, PresenterTarget, Window};

use crate::unix_decode::Picture;
use crate::video_present::Report;

struct Frame {
    picture: Picture,
    geometry: PresentGeometry,
    received: Option<Instant>,
}

#[derive(Default)]
struct Mailbox {
    next: Option<Frame>,
    reports: VecDeque<Report>,
    description: String,
    closed: bool,
}

pub(crate) struct Presentation {
    shared: Arc<Mutex<Mailbox>>,
    notify: mpsc::SyncSender<()>,
    last: Option<(Picture, PresentGeometry)>,
}

impl Presentation {
    pub(crate) fn new(
        _device: &Device,
        _context: &Context,
        window: &Window,
    ) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(Mailbox::default()));
        let (notify, wake) = mpsc::sync_channel(1);
        let target = PresenterTarget::for_window(window);
        let mailbox = shared.clone();
        std::thread::Builder::new()
            .name("queqiao-present".into())
            .spawn(move || run(mailbox, wake, target))
            .map_err(|error| format!("start presentation: {error}"))?;
        Ok(Self {
            shared,
            notify,
            last: None,
        })
    }

    pub(crate) fn submit(
        &mut self,
        window: &Window,
        picture: Picture,
        _hdr: bool,
        received: Instant,
    ) {
        let geometry = PresentGeometry::for_window(window, (picture.width, picture.height));
        self.last = Some((picture.clone(), geometry));
        self.shared.lock().unwrap().next = Some(Frame {
            picture,
            geometry,
            received: Some(received),
        });
        let _ = self.notify.try_send(());
    }

    pub(crate) fn redraw(&mut self, window: &Window) {
        let repaint = window.needs_repaint();
        let Some((picture, previous)) = &mut self.last else {
            return;
        };
        let geometry = PresentGeometry::for_window(window, (picture.width, picture.height));
        if !repaint && geometry == *previous {
            return;
        }
        *previous = geometry;
        let mut shared = self.shared.lock().unwrap();
        if let Some(frame) = &mut shared.next {
            frame.geometry = geometry;
        } else {
            shared.next = Some(Frame {
                picture: picture.clone(),
                geometry,
                received: None,
            });
        }
        drop(shared);
        let _ = self.notify.try_send(());
    }

    pub(crate) fn reports(&self) -> (VecDeque<Report>, u32) {
        (std::mem::take(&mut self.shared.lock().unwrap().reports), 0)
    }

    pub(crate) fn description(&self) -> String {
        self.shared.lock().unwrap().description.clone()
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        let mut shared = self.shared.lock().unwrap();
        shared.closed = true;
        shared.next = None;
        let _ = self.notify.try_send(());
    }
}

fn run(shared: Arc<Mutex<Mailbox>>, wake: mpsc::Receiver<()>, target: PresenterTarget) {
    let mut presenter = match Presenter::for_target(target) {
        Ok(presenter) => presenter,
        Err(error) => {
            shared.lock().unwrap().reports.push_back(Report::Failed {
                error: error.to_string(),
            });
            return;
        }
    };
    shared.lock().unwrap().description = presenter.description();
    while wake.recv().is_ok() {
        let frame = {
            let mut shared = shared.lock().unwrap();
            if shared.closed {
                return;
            }
            shared.next.take()
        };
        let Some(frame) = frame else {
            continue;
        };
        let before = Instant::now();
        let picture = frame.picture;
        let result = presenter.show_placed(
            &picture.texture.lock().unwrap(),
            (picture.width, picture.height),
            frame.geometry,
        );
        let finished = Instant::now();
        let mut shared = shared.lock().unwrap();
        let report = match result {
            Ok(()) => Report::Shown(crate::video_present::Shown {
                #[cfg(target_os = "macos")]
                placement: frame.geometry.placement,
                stamp: frame
                    .received
                    .map(|received| (picture.time as u64, received)),
                finished,
                elapsed: finished.duration_since(before),
            }),
            Err(error) => Report::Failed {
                error: error.to_string(),
            },
        };
        if shared.reports.len() == 64 {
            shared.reports.pop_front();
        }
        shared.reports.push_back(report);
        shared.description = presenter.description();
    }
}
