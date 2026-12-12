//! Files between the phone and the PC, over the session's files stream (QUIC where both sides offer it), with the
//! desktop viewer's protocol and jobs (`queqiao_files::Transfers`). The phone lists the PC's folders, fetches files
//! and folders from them, and sends its own files into them (the PC's Queqiao downloads folder by default). The phone
//! never serves: the PC cannot list, fetch from or name folders on it.
//!
//! What the phone sends are documents the person picked: the app opens them (Android's document picker gives no path)
//! and hands the open files over ([`Pick::Open`]). What comes goes into the folder the app named (`files_folder`), a
//! fetch's files into the folder named when it was asked for.
//!
//! The phone takes only the files it fetched: anything the PC offers by itself is refused. Its clipboard copies of files
//! (the desktop viewer takes those) would fill the phone's storage, over mobile data too, with every copy made on the
//! PC; and a PC of another account the phone helps must not drop files on it.

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use queqiao_files::{EntryKind, FileMessage, Job, JobState, Listing, Transfers, browse};
use serde_json::{Value, json};

/// Why a file the PC offers by itself is refused (shown on the PC).
pub const UNASKED_REFUSED: &str = "the phone takes only the files it fetches";

/// Fetches and their files noted at most (bounded: the PC's word).
const MAX_NOTES: usize = 10_000;

/// The jobs go to the app at most this often while they change.
const JOBS_EVERY: Duration = Duration::from_millis(250);

/// One file the phone sends.
pub enum Pick {
    /// Opened by the app (a picked document), sent under `name`.
    Open(File, String),
    /// A file or folder by its path (the tests and probes).
    Path(PathBuf),
}

/// The phone's side of the session's files.
pub struct PhoneFiles {
    transfers: Transfers,
    /// Where received files go, and fetched ones by default.
    folder: PathBuf,
    /// This side's fetches, and the PC's files announced as answering one of them (`From`): the only files taken.
    fetches: HashSet<u32>,
    asked: HashSet<u32>,
    /// The listing last asked for: only its answer goes to the app (an earlier one is stale).
    last_list: u32,
    /// The jobs as last sent to the app, and when.
    jobs_sent: Value,
    jobs_at: Option<Instant>,
}

impl PhoneFiles {
    pub fn new(folder: PathBuf) -> PhoneFiles {
        PhoneFiles {
            // Received files are taken (the phone asked for them); the PC never browses the phone (not served).
            transfers: Transfers::new(folder.clone(), true),
            folder,
            fetches: HashSet::new(),
            asked: HashSet::new(),
            last_list: 0,
            jobs_sent: Value::Null,
            jobs_at: None,
        }
    }

    /// The files stream is open.
    pub fn opened(&mut self) {
        let _ = self.transfers.opened();
    }

    /// A message from the PC; returns the replies to send.
    pub fn on_message(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        match FileMessage::decode(bytes) {
            Some(FileMessage::From { id, request }) => {
                if self.fetches.contains(&request) && self.asked.len() < MAX_NOTES {
                    self.asked.insert(id);
                }
                self.transfers.on_message(bytes)
            }
            Some(FileMessage::Offer { id, .. }) if !self.asked.remove(&id) => {
                vec![
                    FileMessage::Reject {
                        id,
                        reason: UNASKED_REFUSED.into(),
                    }
                    .encode(),
                ]
            }
            _ => self.transfers.on_message(bytes),
        }
    }

    /// Messages to send now, at most about `room` bytes of file data.
    pub fn take(&mut self, room: usize) -> Vec<Vec<u8>> {
        self.transfers.take(room)
    }

    /// Sends `picks` into the PC's folder `folder` ("" : its Queqiao downloads folder); returns why each that cannot
    /// go does not.
    pub fn send(&mut self, picks: Vec<Pick>, folder: &str) -> Vec<String> {
        let mut problems = Vec::new();
        for pick in picks {
            match pick {
                Pick::Open(file, name) => {
                    if let Err(problem) = self.transfers.send_open(file, &name, folder) {
                        problems.push(problem);
                    }
                }
                Pick::Path(path) => {
                    self.transfers.send_into(&path, folder);
                }
            }
        }
        problems
    }

    /// Lists the PC's folder `path` ("" : its places); the answer comes as a "listing" event.
    pub fn list(&mut self, path: &str) {
        self.last_list = self.transfers.list_remote(path);
    }

    /// Fetches the PC's files or folders `paths` into the phone's folder.
    pub fn fetch(&mut self, paths: &[String]) {
        for path in paths {
            let job = self.transfers.fetch(path, &self.folder);
            if self.fetches.len() < MAX_NOTES {
                self.fetches.insert(job);
            }
        }
    }

    pub fn pause(&mut self, job: u32, paused: bool) {
        self.transfers.pause_job(job, paused);
    }

    pub fn cancel(&mut self, job: u32) {
        self.transfers.cancel_job(job);
    }

    pub fn clear_finished(&mut self) {
        self.transfers.clear_finished(None);
    }

    /// Files on their way (either direction).
    pub fn busy(&self) -> bool {
        self.transfers.busy()
    }

    /// Events for the app since the last call: the listing asked for, the jobs when they changed (at most every
    /// `JOBS_EVERY`, at once when one finishes).
    pub fn events(&mut self, now: Instant) -> Vec<Value> {
        let mut events = Vec::new();
        let finished = !self.transfers.outcomes().is_empty();
        for (id, listing) in self.transfers.listings() {
            if id == self.last_list {
                events.push(json!({ "listing": listing_json(&listing) }));
            }
        }
        if finished || self.jobs_at.is_none_or(|at| now - at >= JOBS_EVERY) {
            let jobs = Value::Array(self.transfers.jobs().iter().map(job_json).collect());
            if jobs != self.jobs_sent {
                events.push(json!({ "transfers": jobs.clone() }));
                self.jobs_sent = jobs;
            }
            self.jobs_at = Some(now);
        }
        events
    }
}

fn kind_name(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Folder => "folder",
        EntryKind::Drive => "drive",
        EntryKind::Place => "place",
    }
}

/// A listing for the app: its folder, the folder above, why it could not be read, and its entries (folders first).
pub fn listing_json(listing: &Listing) -> Value {
    let entries: Vec<Value> = listing
        .entries
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                // Its full path as that PC writes paths (to list or fetch it), and what to show: in the places list
                // the names are full paths (C:\Users\me\Desktop shows as Desktop).
                "path": browse::child(&listing.path, &entry.name),
                "label": if listing.path.is_empty() { browse::last_part(&entry.name) } else { entry.name.as_str() },
                "kind": kind_name(entry.kind),
                "size": entry.size,
                "modified": entry.modified,
            })
        })
        .collect();
    json!({
        "path": listing.path,
        "parent": listing.parent,
        "error": listing.error,
        "entries": entries,
    })
}

/// A job for the app's transfer list.
pub fn job_json(job: &Job) -> Value {
    let (state, reason) = match &job.state {
        JobState::Waiting => ("waiting", ""),
        JobState::Going => ("going", ""),
        JobState::Paused => ("paused", ""),
        JobState::Done => ("done", ""),
        JobState::Failed(reason) => ("failed", reason.as_str()),
        JobState::Cancelled => ("cancelled", ""),
    };
    json!({
        "id": job.id,
        "name": job.name,
        "sending": job.sending,
        "from": job.from,
        "to": job.to,
        "files": job.files,
        "files_done": job.files_done,
        "bytes": job.bytes,
        "bytes_done": job.bytes_done,
        "state": state,
        "reason": reason,
        // Older PCs still send the old rejection when an upload does not fit.
        "storage_full": reason == queqiao_files::INSUFFICIENT_SPACE
            || (job.sending && reason == "there is not enough free disk space on that PC"),
        "arrived": job.arrived.as_deref().map(Path::to_string_lossy),
        "can_pause": job.can_pause,
    })
}

/// A file the app opened, by its descriptor: the core owns it from here (closed when sent or dropped).
#[cfg(unix)]
pub fn open_descriptor(fd: i64) -> Option<File> {
    use std::os::fd::FromRawFd;
    let fd = i32::try_from(fd).ok().filter(|fd| *fd > 2)?;
    // SAFETY: the app detached this descriptor for the core (ParcelFileDescriptor.detachFd) and no longer uses it.
    Some(unsafe { File::from_raw_fd(fd) })
}

#[cfg(not(unix))]
pub fn open_descriptor(_fd: i64) -> Option<File> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// The phone and a PC (serving its folders) talking until nothing moves for a while.
    fn pump(phone: &mut PhoneFiles, pc: &mut Transfers) {
        let mut quiet = 0;
        for _ in 0..20_000 {
            let (mut to_pc, mut to_phone): (VecDeque<Vec<u8>>, VecDeque<Vec<u8>>) =
                (phone.take(256 * 1024).into(), pc.take(256 * 1024).into());
            let moved = !to_pc.is_empty() || !to_phone.is_empty();
            while !to_pc.is_empty() || !to_phone.is_empty() {
                while let Some(message) = to_pc.pop_front() {
                    to_phone.extend(pc.on_message(&message));
                }
                while let Some(message) = to_phone.pop_front() {
                    to_pc.extend(phone.on_message(&message));
                }
            }
            let _ = pc.outcomes();
            if moved || phone.busy() || pc.busy() {
                quiet = 0;
            } else {
                quiet += 1;
                if quiet > 40 {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the sides did not settle");
    }

    #[test]
    fn storage_failure_flag_covers_local_downloads_and_older_pc_uploads() {
        let mut job = Job {
            id: 1,
            name: "porthole.png".into(),
            sending: false,
            from: String::new(),
            to: String::new(),
            files: 1,
            files_done: 0,
            bytes: 1024,
            bytes_done: 0,
            state: JobState::Failed(queqiao_files::INSUFFICIENT_SPACE.into()),
            arrived: None,
            can_pause: false,
        };
        assert_eq!(job_json(&job)["storage_full"], true);
        job.state = JobState::Failed("there is not enough free disk space on that PC".into());
        assert_eq!(job_json(&job)["storage_full"], false);
        job.sending = true;
        assert_eq!(job_json(&job)["storage_full"], true);
        job.state = JobState::Failed("permission denied".into());
        assert_eq!(job_json(&job)["storage_full"], false);
    }

    #[test]
    fn the_phone_lists_fetches_and_sends_and_takes_only_what_it_fetched() {
        let root = std::env::temp_dir().join(format!("queqiao-phone-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let share = root.join("pc").join("share");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("report.pdf"), vec![3u8; 50_000]).unwrap();
        let phone_folder = root.join("phone").join("Download").join("Queqiao");
        std::fs::create_dir_all(root.join("phone")).unwrap();
        let picked = root.join("phone").join("picked");
        std::fs::write(&picked, b"a photo").unwrap();
        let mut phone = PhoneFiles::new(phone_folder.clone());
        let mut pc = Transfers::new(root.join("pc").join("downloads"), true);
        pc.serve_browsing(true);
        phone.opened();
        pc.opened();

        // The PC's folder listed: only the answer to the last request goes to the app.
        phone.list("");
        phone.list(&share.to_string_lossy());
        pump(&mut phone, &mut pc);
        let events = phone.events(Instant::now());
        let listings: Vec<&Value> = events.iter().filter_map(|e| e.get("listing")).collect();
        assert_eq!(listings.len(), 1, "{events:?}");
        assert_eq!(listings[0]["path"], json!(share.to_string_lossy()));
        assert_eq!(listings[0]["entries"][0]["name"], "report.pdf");
        assert_eq!(listings[0]["entries"][0]["kind"], "file");
        assert_eq!(listings[0]["entries"][0]["size"], 50_000);
        assert_eq!(
            listings[0]["entries"][0]["path"],
            json!(share.join("report.pdf").to_string_lossy())
        );
        assert_eq!(listings[0]["entries"][0]["label"], "report.pdf");

        // Fetched into the phone's folder; a picked document sent under its own name.
        phone.fetch(&[share.join("report.pdf").to_string_lossy().into_owned()]);
        let problems = phone.send(
            vec![Pick::Open(File::open(&picked).unwrap(), "IMG_1.jpg".into())],
            "",
        );
        assert!(problems.is_empty(), "{problems:?}");
        pump(&mut phone, &mut pc);
        assert_eq!(
            std::fs::read(phone_folder.join("report.pdf"))
                .unwrap()
                .len(),
            50_000
        );
        assert_eq!(
            std::fs::read(root.join("pc").join("downloads").join("IMG_1.jpg")).unwrap(),
            b"a photo"
        );
        let events = phone.events(Instant::now() + JOBS_EVERY);
        let jobs = events
            .iter()
            .find_map(|e| e.get("transfers"))
            .and_then(Value::as_array)
            .expect("the jobs");
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().all(|job| job["state"] == "done"), "{jobs:?}");
        let fetched = jobs.iter().find(|job| job["sending"] == false).unwrap();
        assert_eq!(fetched["bytes_done"], 50_000);
        assert_eq!(
            fetched["arrived"],
            json!(phone_folder.join("report.pdf").to_string_lossy())
        );
        // Unchanged jobs are not sent again.
        assert!(phone.events(Instant::now() + JOBS_EVERY * 4).is_empty());

        // A clipboard copy made on the PC, a file the PC sends by itself: refused, nothing written on the phone.
        let copied = share.join("copied.txt");
        std::fs::write(&copied, b"copied on the PC").unwrap();
        pc.send_clipboard(std::slice::from_ref(&copied)).unwrap();
        let pushed = share.join("pushed.apk");
        std::fs::write(&pushed, b"not asked for").unwrap();
        pc.send(&pushed).unwrap();
        pump(&mut phone, &mut pc);
        for name in ["copied.txt", "pushed.apk"] {
            assert!(!phone_folder.join(name).exists(), "{name} written");
            let refused = pc.jobs().into_iter().find(|job| job.name == name).unwrap();
            assert_eq!(refused.state, JobState::Failed(UNASKED_REFUSED.into()));
        }

        // The PC cannot list the phone's folders.
        let asked = pc.list_remote(&phone_folder.to_string_lossy());
        pump(&mut phone, &mut pc);
        let answer = pc.listings();
        assert_eq!(answer.len(), 1);
        assert_eq!(answer[0].0, asked);
        assert!(!answer[0].1.error.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn descriptors_are_taken_only_when_they_can_be_the_apps() {
        assert!(open_descriptor(-1).is_none());
        assert!(open_descriptor(1).is_none());
        assert!(open_descriptor(i64::from(i32::MAX) + 1).is_none());
    }
}
