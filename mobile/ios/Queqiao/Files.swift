import Foundation
import Network
import UIKit
import UniformTypeIdentifiers
import UserNotifications

/// Something the files have to say once (a file that cannot go, a transfer cut off by the session's end), shown a few
/// seconds at the bottom of the screen (FilesView.swift's `FilesNotes`); `id` tells two alike apart.
struct FilesNote: Equatable {
    let id = UUID()
    let text: String
}

/// Files between the phone and the PC (the core's files.rs, through `Engine`): the PC's folders listed, its files and
/// folders fetched into the app's Documents folder (the Files app shows it: On My iPhone › Queqiao), the phone's photos,
/// videos and documents sent into a PC folder; the transfers as the core reports them. The phone never lets the PC into
/// its own storage. One per app.
///
/// What the phone sends goes to the core by path ("send_files"), and the core opens each file only when its turn comes
/// (a few at a time): so the app first copies each into a folder of its own (`outboxRoot`, one folder per file to keep
/// its name) and removes the copy once the core reports its job finished, or when the session ends.
final class Files: ObservableObject {
    static let shared = Files()

    /// The session's transfers, oldest first (the core's jobs).
    @Published private(set) var jobs: [TransferJob] = []
    /// The PC folder shown, nil while it is asked for.
    @Published private(set) var listing: RemoteListing?
    /// The PC folder asked for last ("": the PC's places), kept while the files screen is closed and opened again.
    @Published private(set) var path = ""
    /// True while any transfer is unfinished, or picked files are still being copied to go: iOS is asked for time to
    /// finish them when the app leaves the screen, and the session's keep-alive reads it.
    @Published private(set) var moving = false
    /// The phone is on mobile data (the transfers say so while files move).
    @Published private(set) var cellular = false
    @Published private(set) var note: FilesNote?

    /// Where files from the PC go: the app's Documents folder, which the Files app shows (UIFileSharingEnabled and
    /// LSSupportsOpeningDocumentsInPlace in project.yml).
    let folder: URL
    /// The copies of what the phone sends, until their transfers end; emptied at each start and session.
    private let outboxRoot: URL
    /// The paths of the copies given to the core, as its jobs report them in "from".
    private var outbox = Set<String>()
    /// Picks still being copied for the core.
    private var preparing = 0
    /// Counts the sessions: copies made for an earlier session are not sent into a later one.
    private var generation = 0
    /// iOS's time to finish the transfers in the background, while any is unfinished.
    private var backgroundTask = UIBackgroundTaskIdentifier.invalid
    /// The jobs seen unfinished since files began to move: told in a notification when they end in the background.
    private var watched = Set<Int>()
    private let network = NWPathMonitor()

    private init() {
        folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        outboxRoot = FileManager.default.temporaryDirectory.appendingPathComponent("Outbox", isDirectory: true)
        // Copies left by an earlier run (the app was stopped while they went) are of no use now.
        try? FileManager.default.removeItem(at: outboxRoot)
        network.pathUpdateHandler = { [weak self] path in
            DispatchQueue.main.async { self?.cellular = path.usesInterfaceType(.cellular) }
        }
        network.start(queue: .global(qos: .utility))
        tellFolder()
    }

    private var engine: Engine { Engine.shared }

    /// The PC of the open session (connected: files can move), nil without one.
    var openDevice: Device? {
        guard case .session(let device) = engine.screen,
              engine.session.stage == "connected" || engine.session.stage == "picture" else { return nil }
        return device
    }

    /// How the received files' folder reads in the Files app: "On My iPhone › Queqiao".
    var folderName: String {
        let place = UIDevice.current.userInterfaceIdiom == .pad
            ? NSLocalizedString("On My iPad", comment: "") : NSLocalizedString("On My iPhone", comment: "")
        let app = Bundle.main.localizedInfoDictionary?["CFBundleDisplayName"] as? String
            ?? Bundle.main.infoDictionary?["CFBundleDisplayName"] as? String ?? "Queqiao"
        return "\(place) › \(app)"
    }

    /// A new session (or help) begins: what the last one listed and moved is gone, and the core is told where files
    /// go (before the session, which takes the folder when it starts).
    func sessionStarting() {
        generation += 1
        jobs = []
        listing = nil
        path = ""
        clearOutbox()
        updateMoving()
        tellFolder()
    }

    /// An event of the core: true when it is the files' own (nothing else handles it then). The session's end is
    /// looked at too (a transfer cut off by it is said), and left to the engine.
    func onEvent(_ event: [String: Any]) -> Bool {
        if let list = event["transfers"] as? [Any] {
            jobsChanged(TransferJob.list(list))
            return true
        }
        if let object = event["listing"] as? [String: Any] {
            // The answer to the last folder asked for (the core drops earlier ones), its path as the PC writes it.
            let answer = RemoteListing.of(object)
            listing = answer
            path = answer.path
            return true
        }
        if let problem = event["files_problem"] {
            say(String(format: NSLocalizedString("A file can't be sent: %@", comment: ""), "\(problem)"))
            return true
        }
        if let session = event["session"] as? [String: Any], session["state"] as? String == "ended" {
            if session["files_cut_off"] as? Bool == true {
                say(NSLocalizedString("A file transfer was cut off when the session ended", comment: ""))
            }
            jobsChanged([])
            clearOutbox()
        }
        return false
    }

    /// Says `text` for a few seconds (the last said replaces the one before).
    func say(_ text: String) {
        let said = FilesNote(text: text)
        note = said
        DispatchQueue.main.asyncAfter(deadline: .now() + 4) { [weak self] in
            if self?.note == said { self?.note = nil }
        }
    }

    // MARK: Commands

    /// The PC's folder `path` ("": its places): the listing comes into `listing`.
    func list(_ path: String) {
        self.path = path
        listing = nil
        engine.command(["list_folder": path])
    }

    /// The PC's files and folders `paths` to the phone's folder.
    func fetch(_ paths: [String]) {
        guard !paths.isEmpty else { return }
        engine.command(["fetch": ["paths": paths]])
        askNotificationsOnce()
    }

    func pause(_ job: TransferJob, _ paused: Bool) {
        engine.command(["pause_transfer": ["id": job.id, "paused": paused]])
    }

    /// Every unfinished transfer that can pause paused, or resumed.
    func pauseAll(_ paused: Bool) {
        for job in jobs where !job.finished && job.canPause && (job.state == "paused") != paused {
            pause(job, paused)
        }
    }

    func cancel(_ job: TransferJob) { engine.command(["cancel_transfer": job.id]) }

    func cancelAll() {
        for job in jobs where !job.finished { cancel(job) }
    }

    /// The finished transfers out of the list.
    func clearFinished() { engine.command(["clear_transfers": [String: Any]()]) }

    // MARK: Sending

    /// Photos and videos picked in the library (PHPicker's providers), as they are, to the PC's `folder` ("": its
    /// Downloads\Queqiao folder). Each is copied out of the provider first (its file lasts only while it is read).
    func sendPhotos(_ providers: [NSItemProvider], into folder: String) {
        guard !providers.isEmpty else { return }
        prepare(into: folder) { batch in
            let group = DispatchGroup()
            for (index, provider) in providers.enumerated() {
                guard let type = Files.mediaType(of: provider) else {
                    batch.add(index, nil)
                    continue
                }
                group.enter()
                provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
                    let name = url.map { Files.mediaName(provider, $0, type) }
                    batch.add(index, url.flatMap { self.stage($0, named: name, how: .copy) })
                    group.leave()
                }
            }
            group.wait()
        }
    }

    /// Documents the picker copied for the app (asCopy: they are the app's own) to the PC's `folder`.
    func sendDocuments(_ urls: [URL], into folder: String) {
        guard !urls.isEmpty else { return }
        prepare(into: folder) { batch in
            for (index, url) in urls.enumerated() { batch.add(index, self.stage(url, how: .move)) }
        }
    }

    /// A document another app gave Queqiao (its share sheet's Queqiao, "Open in"): it goes to the open session's PC,
    /// into its Downloads\Queqiao folder, as a picked file does. Without a session it says to connect first.
    func openShared(_ url: URL) {
        guard url.isFileURL else { return }
        guard let device = openDevice else {
            dropInboxCopy(url)
            say(NSLocalizedString("Connect to a PC first, then share the files again", comment: ""))
            return
        }
        guard mayShare(url) else {
            say(Files.unopenedText(1))
            return
        }
        prepare(into: "", announce: device.name) { batch in
            if self.inSystemInbox(url) {
                // The system's copy for the app (from an app that is no file provider): moved, nothing left behind.
                batch.add(0, self.stage(url, how: .move))
                self.dropInboxCopy(url)
            } else {
                batch.add(0, self.stage(url, how: .coordinatedCopy))
            }
        }
    }

    /// Copies files for the core off the main thread (`copy` fills the batch, blocking as long as it needs), then
    /// sends what was copied into the PC's `folder`; `announce`: the PC's name, said once they go (files shared from
    /// another app).
    private func prepare(into folder: String, announce: String? = nil, copy: @escaping (Batch) -> Void) {
        let session = generation
        preparing += 1
        updateMoving()
        askNotificationsOnce()
        DispatchQueue.global(qos: .userInitiated).async {
            let batch = Batch()
            copy(batch)
            DispatchQueue.main.async { self.send(batch, into: folder, session: session, announce: announce) }
        }
    }

    private func send(_ batch: Batch, into folder: String, session: Int, announce: String?) {
        preparing -= 1
        let (copies, failed) = batch.result
        let files = copies.map { ["path": $0.path] }
        if session == generation, !copies.isEmpty, openDevice != nil,
           engine.command(["send_files": ["files": files, "folder": folder]]) {
            outbox.formUnion(copies.map(\.path))
            if let name = announce { say(String(format: NSLocalizedString("Sending to %@", comment: ""), name)) }
        } else {
            copies.forEach(removeCopy)
        }
        if failed > 0 { say(Files.unopenedText(failed)) }
        updateMoving()
    }

    /// How a file becomes a copy of the outbox: moved (the app's own), copied, or copied through a file coordinator
    /// (another app's file, which may have to come from the cloud first).
    private enum Staging { case move, copy, coordinatedCopy }

    /// `url` put into a new folder of the outbox, under `name` (else its own name); nil when it cannot be read. Runs off
    /// the main thread (it uses only what never changes).
    private func stage(_ url: URL, named name: String? = nil, how: Staging) -> URL? {
        let manager = FileManager.default
        let slot = outboxRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let target = slot.appendingPathComponent(Files.safeName(name ?? url.lastPathComponent))
        guard (try? manager.createDirectory(at: slot, withIntermediateDirectories: true)) != nil else { return nil }
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        var done = false
        switch how {
        case .move:
            done = (try? manager.moveItem(at: url, to: target)) != nil
                || (try? manager.copyItem(at: url, to: target)) != nil
        case .copy:
            done = (try? manager.copyItem(at: url, to: target)) != nil
        case .coordinatedCopy:
            var problem: NSError?
            NSFileCoordinator().coordinate(readingItemAt: url, options: [], error: &problem) { readable in
                done = (try? manager.copyItem(at: readable, to: target)) != nil
            }
        }
        if done { return target }
        try? manager.removeItem(at: slot)
        return nil
    }

    /// A copy of the outbox removed with its folder (only ever one of the outbox's own).
    private func removeCopy(_ copy: URL) {
        let slot = copy.deletingLastPathComponent()
        guard slot.deletingLastPathComponent().standardizedFileURL.path == outboxRoot.standardizedFileURL.path else { return }
        try? FileManager.default.removeItem(at: slot)
    }

    private func clearOutbox() {
        outbox.removeAll()
        try? FileManager.default.removeItem(at: outboxRoot)
    }

    /// The Inbox in Documents, where iOS puts a copy of a document from an app that is no file provider (Mail's
    /// attachments) before it gives it to Queqiao.
    private var systemInbox: URL { folder.appendingPathComponent("Inbox", isDirectory: true) }

    private func inSystemInbox(_ url: URL) -> Bool {
        Files.within(url, systemInbox)
    }

    /// The system's copy of a shared document removed (it is never sent now), and its Inbox with it once empty: the
    /// Files app shows the Documents folder.
    private func dropInboxCopy(_ url: URL) {
        let manager = FileManager.default
        if inSystemInbox(url) { try? manager.removeItem(at: url) }
        if (try? manager.contentsOfDirectory(atPath: systemInbox.path))?.isEmpty == true {
            try? manager.removeItem(at: systemInbox)
        }
    }

    /// A shared document Queqiao may send: anything outside the app's own container, and in it only what the Files app
    /// shows (Documents: a received file sent back, say). Never the app's own settings, login or keys.
    private func mayShare(_ url: URL) -> Bool {
        let home = URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
        return !Files.within(url, home) || Files.within(url, folder)
    }

    /// `url` is `folder` or inside it (links resolved, as /var and /private/var are the same place).
    private static func within(_ url: URL, _ folder: URL) -> Bool {
        let path = url.resolvingSymlinksInPath().standardizedFileURL.path
        let base = folder.resolvingSymlinksInPath().standardizedFileURL.path
        return path == base || path.hasPrefix(base.hasSuffix("/") ? base : base + "/")
    }

    /// A file's name as one part of a path ("file" for none).
    static func safeName(_ name: String) -> String {
        let clean = name.replacingOccurrences(of: "/", with: "_").trimmingCharacters(in: .whitespacesAndNewlines)
        return clean.isEmpty || clean == "." || clean == ".." ? "file" : clean
    }

    /// The type a photo or video is read as: the provider's own (its best, as taken: HEIC, HEVC), not a conversion.
    private static func mediaType(of provider: NSItemProvider) -> String? {
        let types = provider.registeredTypeIdentifiers
        return types.first { identifier in
            guard let type = UTType(identifier) else { return false }
            return type.conforms(to: .image) || type.conforms(to: .audiovisualContent)
        } ?? types.first
    }

    /// A photo's or video's name as the library has it ("IMG_0042.HEIC"), with its file's extension.
    private static func mediaName(_ provider: NSItemProvider, _ file: URL, _ type: String) -> String {
        let ext = file.pathExtension.isEmpty ? (UTType(type)?.preferredFilenameExtension ?? "") : file.pathExtension
        guard let base = provider.suggestedName, !base.isEmpty else { return file.lastPathComponent }
        if (base as NSString).pathExtension.isEmpty && !ext.isEmpty { return "\(base).\(ext)" }
        return base
    }

    private static func unopenedText(_ count: Int) -> String {
        count == 1 ? NSLocalizedString("1 file couldn't be opened on the phone", comment: "")
            : String(format: NSLocalizedString("%lld files couldn't be opened on the phone", comment: ""), Int64(count))
    }

    // MARK: The transfers going on

    private func tellFolder() {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        engine.command(["files_folder": folder.path])
    }

    private func jobsChanged(_ list: [TransferJob]) {
        if list != jobs { jobs = list }
        for job in list where !job.finished { watched.insert(job.id) }
        // The copies of what was sent go once their job is over.
        for job in list where job.sending && job.finished && outbox.contains(job.from) {
            outbox.remove(job.from)
            removeCopy(URL(fileURLWithPath: job.from))
        }
        updateMoving()
    }

    private func updateMoving() {
        let now = preparing > 0 || jobs.contains { !$0.finished }
        if now != moving {
            moving = now
            if !now { tellFinished() }
        }
        // In the background, a files-only session has no sound engine to keep the app running: silence does.
        KeepAlive.shared.hold(now && Engine.shared.filesOnly)
        if now {
            if backgroundTask == .invalid {
                backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Queqiao files") { [weak self] in
                    self?.endBackgroundTask()
                }
            }
        } else {
            endBackgroundTask()
        }
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    /// Asked once, with the first transfer: whether the app may say when transfers end while it is not on the screen.
    private func askNotificationsOnce() {
        let key = "filesAskedNotifications"
        guard !UserDefaults.standard.bool(forKey: key) else { return }
        UserDefaults.standard.set(true, forKey: key)
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    /// The transfers ended with the app off the screen: one notification says how (the one transfer's name and end,
    /// or how many of them are done).
    private func tellFinished() {
        let ended = jobs.filter { watched.contains($0.id) && $0.finished }
        watched.removeAll()
        guard !ended.isEmpty, UIApplication.shared.applicationState != .active else { return }
        let content = UNMutableNotificationContent()
        content.title = NSLocalizedString("File transfers finished", comment: "")
        if ended.count == 1 {
            content.body = "\(ended[0].name): \(FileText.jobLine(ended[0]))"
        } else {
            let done = ended.filter { $0.state == "done" }.count
            content.body = String(format: NSLocalizedString("%lld of %lld done", comment: ""), Int64(done),
                                  Int64(ended.count))
        }
        content.sound = .default
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: "files", content: content, trigger: nil))
    }
}

/// The files of one pick as they are copied (from the providers' threads): each copy by its place in the pick, and how
/// many could not be copied.
private final class Batch {
    private let lock = NSLock()
    private var copies: [(Int, URL)] = []
    private var failed = 0

    func add(_ index: Int, _ copy: URL?) {
        lock.lock()
        defer { lock.unlock() }
        if let copy = copy { copies.append((index, copy)) } else { failed += 1 }
    }

    /// The copies in the pick's order, and how many failed.
    var result: ([URL], Int) {
        lock.lock()
        defer { lock.unlock() }
        return (copies.sorted { $0.0 < $1.0 }.map(\.1), failed)
    }
}
