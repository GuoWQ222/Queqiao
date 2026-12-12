//! The clipboard on macOS, with the API of Windows' clipboard.rs and Linux's clipboard_x11.rs: text, images and files,
//! shared between the viewer and the agent. macOS tells no one when something is copied, so a watcher thread
//! ("queqiao-clipboard") looks at the general pasteboard's change count four times a second, reads what was copied
//! and reports it; what comes from the other side it writes there itself, and its own writes are not reported.
//! Content a password manager or a program marks as private (pasteboard.rs) is left alone. From macOS 15.4 on the
//! person can refuse a program the pasteboard (Privacy & Security): then nothing is read (looking at the change count
//! never asks).
//!
//! Formats: text as public.utf8-plain-text; images as PNG and TIFF (read from either; both written, as many Mac
//! programs take only TIFF), going between the sides as device-independent bitmaps; files as file URLs, one per
//! pasteboard item (Finder's copy and paste).

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::sel;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardAccessBehavior,
    NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};

use crate::clip::{ClipContent, MAX_IMAGE, dib_ok};
use crate::clip_convert::{bmp_file, dib_from_png, files_from_uris, png_from_dib};
use crate::pasteboard::{FILE_URL, Kind, PNG, TEXT, TIFF, WrittenText, kinds};

/// How often the pasteboard's change count is looked at.
const POLL: Duration = Duration::from_millis(250);

pub struct Clipboard {
    sets: Sender<ClipContent>,
    changes: Receiver<ClipContent>,
    thread: Option<JoinHandle<()>>,
}

impl Clipboard {
    pub fn start() -> Result<Clipboard, String> {
        let (sets, pending) = mpsc::channel();
        let (change_sender, changes) = mpsc::channel();
        let (ready_sender, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("queqiao-clipboard".into())
            .spawn(move || watch(&pending, &change_sender, &ready_sender))
            .map_err(|e| e.to_string())?;
        // Back once the watcher knows what was there before, so a copy right after this is reported (as on X11).
        ready
            .recv()
            .map_err(|_| "the clipboard thread ended".to_string())?;
        Ok(Clipboard {
            sets,
            changes,
            thread: Some(thread),
        })
    }

    /// Puts `text` on this Mac's clipboard (from the other side).
    pub fn set_text(&self, text: String) {
        self.set(ClipContent::Text(text));
    }

    /// Puts text, an image or files on this Mac's clipboard (from the other side).
    pub fn set(&self, content: ClipContent) {
        // An image from the other side goes on the clipboard only as a well-formed bitmap.
        if let ClipContent::Image(bytes) = &content
            && !dib_ok(bytes)
        {
            return;
        }
        let _ = self.sets.send(content);
    }

    /// What was copied on this Mac since the last call, if anything (the latest only).
    pub fn changed(&self) -> Option<ClipContent> {
        self.changes.try_iter().last()
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // The watcher ends when its channel closes (within one poll).
        let (closed, _) = mpsc::channel();
        self.sets = closed;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(pending: &Receiver<ClipContent>, changes: &Sender<ClipContent>, ready: &Sender<()>) {
    // What is there already was copied before the session: not reported, as on the other systems.
    let mut seen = autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());
    let mut written_text = WrittenText::default();
    let _ = ready.send(());
    loop {
        match pending.recv_timeout(POLL) {
            Ok(content) => {
                seen = autoreleasepool(|_| {
                    let pasteboard = NSPasteboard::generalPasteboard();
                    write(&pasteboard, content, &mut written_text)
                });
            }
            Err(RecvTimeoutError::Timeout) => {
                let copied = autoreleasepool(|_| {
                    let pasteboard = NSPasteboard::generalPasteboard();
                    let count = pasteboard.changeCount();
                    if count == seen {
                        return None;
                    }
                    seen = count;
                    Some(if reading_refused(&pasteboard) {
                        None
                    } else {
                        read(&pasteboard)
                    })
                });
                if let Some(Some(content)) = copied
                    && changes.send(content).is_err()
                {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Whether the person refused this program the pasteboard (macOS 15.4 and later ask about it; older ones have no
/// such setting and no such method).
fn reading_refused(pasteboard: &NSPasteboard) -> bool {
    pasteboard.respondsToSelector(sel!(accessBehavior))
        && pasteboard.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny
}

fn pasteboard_type(name: &str) -> Retained<NSString> {
    NSString::from_str(name)
}

/// What the pasteboard holds, as the other side takes it: files, an image or text (pasteboard.rs chooses).
fn read(pasteboard: &NSPasteboard) -> Option<ClipContent> {
    let types: Vec<String> = pasteboard
        .types()?
        .iter()
        .map(|name| name.to_string())
        .collect();
    kinds(&types).into_iter().find_map(|kind| match kind {
        Kind::Files => read_files_from(pasteboard).map(ClipContent::Files),
        Kind::Png => data(pasteboard, PNG)
            .and_then(|png| dib_from_png(&png))
            .map(ClipContent::Image),
        Kind::Tiff => data(pasteboard, TIFF)
            .and_then(|tiff| convert(&tiff, NSBitmapImageFileType::PNG))
            .and_then(|png| dib_from_png(&png))
            .map(ClipContent::Image),
        Kind::Text => pasteboard
            .stringForType(&pasteboard_type(TEXT))
            .map(|text| ClipContent::Text(text.to_string())),
    })
}

/// A type's bytes, unless larger than an image may be.
fn data(pasteboard: &NSPasteboard, name: &str) -> Option<Vec<u8>> {
    let data = pasteboard.dataForType(&pasteboard_type(name))?;
    (data.len() <= MAX_IMAGE).then(|| data.to_vec())
}

/// An image file (PNG, TIFF, BMP: whatever the system reads) in another format.
fn convert(bytes: &[u8], format: NSBitmapImageFileType) -> Option<Vec<u8>> {
    let image = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(bytes))?;
    let options = NSDictionary::<NSString, AnyObject>::new();
    unsafe { image.representationUsingType_properties(format, &options) }.map(|data| data.to_vec())
}

/// The files on the pasteboard: each item's file URL as a path (a file reference URL, file:///.file/id=..., too).
fn read_files_from(pasteboard: &NSPasteboard) -> Option<Vec<PathBuf>> {
    let items = pasteboard.pasteboardItems()?;
    let file_url = pasteboard_type(FILE_URL);
    let mut paths = Vec::new();
    for item in items.iter() {
        let Some(text) = item.stringForType(&file_url) else {
            continue;
        };
        let path = NSURL::URLWithString(&text)
            .and_then(|url| url.filePathURL())
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string()))
            .or_else(|| files_from_uris(&text.to_string())?.into_iter().next());
        paths.extend(path);
    }
    (!paths.is_empty()).then_some(paths)
}

/// Replaces the pasteboard's content with `content`.
fn write(pasteboard: &NSPasteboard, content: ClipContent, written_text: &mut WrittenText) -> isize {
    let current = pasteboard.changeCount();
    if let ClipContent::Text(text) = &content
        && written_text.is_current(current, text)
    {
        return current;
    }
    let count = pasteboard.clearContents();
    written_text.last = None;
    match content {
        ClipContent::Text(text) => {
            if pasteboard.setString_forType(&NSString::from_str(&text), &pasteboard_type(TEXT)) {
                written_text.last = Some((count, text));
            }
        }
        ClipContent::Image(dib) => {
            // 24- and 32-bit bitmaps straight to PNG; other depths through a bitmap file the system reads.
            let Some(png) =
                png_from_dib(&dib).or_else(|| convert(&bmp_file(&dib), NSBitmapImageFileType::PNG))
            else {
                return count;
            };
            pasteboard.setData_forType(Some(&NSData::with_bytes(&png)), &pasteboard_type(PNG));
            if let Some(tiff) = convert(&png, NSBitmapImageFileType::TIFF) {
                pasteboard
                    .setData_forType(Some(&NSData::with_bytes(&tiff)), &pasteboard_type(TIFF));
            }
        }
        ClipContent::Files(paths) => {
            let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
                .iter()
                .map(|path| {
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                    ProtocolObject::from_retained(url)
                })
                .collect();
            pasteboard.writeObjects(&NSArray::from_retained_slice(&urls));
        }
    }
    count
}

/// The clipboard's text, if it holds any (`_owner`: Windows' window to open the clipboard with; none here).
pub fn read_text(_owner: Option<u32>) -> Option<String> {
    autoreleasepool(|_| {
        NSPasteboard::generalPasteboard()
            .stringForType(&pasteboard_type(TEXT))
            .map(|text| text.to_string())
    })
}

/// The files and folders on the clipboard (copied in Finder), if any.
pub fn read_files(_owner: Option<u32>) -> Option<Vec<PathBuf>> {
    autoreleasepool(|_| read_files_from(&NSPasteboard::generalPasteboard()))
}
