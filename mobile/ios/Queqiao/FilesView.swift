import SwiftUI

/// The files screen's two pages: the PC's folders, the transfers.
private enum FilesTab: String {
    case pc, transfers
}

/// Where an upload comes from: the photo library, or documents (the Files app's places, iCloud Drive, other apps').
enum UploadSource: String, Identifiable {
    case photos, documents

    var id: String { rawValue }
}

/// The session's file transfer screen, as Android's: the PC's folders, from its places (drives, Desktop, Documents,
/// Downloads) down; files and folders chosen there come to the phone's Documents folder (the Files app's On My iPhone ›
/// Queqiao); the phone's photos, videos and documents go up into the folder shown (from the places: the PC's
/// Downloads\Queqiao). The transfers page shows each with its progress, pause and cancel, and opens what came.
///
/// For a files-only session (`Engine.filesOnly`) it is the whole session: it shows the session's stage until files can
/// move, asks for the PC's password when the PC is locked, and leaving it ends the session (not while files move:
/// leaving would stop them).
struct FilesView: View {
    let device: Device
    /// Leaves the screen: back to the picture, or, for files only, the end of the session.
    let close: () -> Void
    @EnvironmentObject var engine: Engine
    @ObservedObject private var files = Files.shared
    @State private var tab = FilesTab.pc
    /// The PC paths chosen to download.
    @State private var selected = Set<String>()
    /// The PC folder the upload being picked goes into (the one shown when it was asked for).
    @State private var uploadInto = ""
    @State private var source: UploadSource?
    @State private var password = ""
    /// A transfer whose cancel waits for a yes, or all of them.
    @State private var cancelling: TransferJob?
    @State private var cancellingAll = false

    init(device: Device, close: @escaping () -> Void) {
        self.device = device
        self.close = close
    }

    /// Files can move: the session is connected.
    private var open: Bool { engine.session.stage == "connected" || engine.session.stage == "picture" }

    var body: some View {
        VStack(spacing: 0) {
            topBar
            if open {
                tabs
                if tab == .pc { pcPage } else { transfersPage }
            } else {
                stageView.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(Q.night.ignoresSafeArea())
        // Over the picture (a full-screen cover) the window's own notes are hidden: this one shows them.
        .filesNotes(shown: !engine.filesOnly)
        .onAppear { if open { files.list(files.path) } }
        .onChange(of: open) { now in if now { files.list(files.path) } }
        .sheet(item: $source) { source in picker(source).ignoresSafeArea() }
        // The PC is locked (the picture's session asks the same): its password unlocks it.
        .alert("The PC is locked", isPresented: Binding(get: { engine.session.passwordNeeded }, set: { _ in })) {
            SecureField("Password", text: $password)
            Button("Unlock") {
                engine.password(password)
                password = ""
            }
            Button("Disconnect", role: .cancel) { engine.disconnect() }
        } message: {
            Text("Type the PC's Windows password to unlock it.")
        }
    }

    // MARK: The top, the pages

    private var topBar: some View {
        HStack(spacing: 8) {
            FilesIcon(symbol: "xmark", label: "Close", id: "files_close", action: leave)
            VStack(alignment: .leading, spacing: 2) {
                Text("Files").font(.system(size: 17, weight: .bold)).foregroundColor(Q.nightText)
                    .accessibilityIdentifier("files_title")
                Text(verbatim: device.name).font(.system(size: 12)).foregroundColor(Q.nightMuted).lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
    }

    /// The close button: back to the picture; for files only, the session's end, not while files still move.
    private func leave() {
        if engine.filesOnly && open && files.moving {
            files.say(NSLocalizedString("Files are still on their way: wait for them or cancel them before leaving.",
                                        comment: ""))
        } else {
            close()
        }
    }

    private var tabs: some View {
        let going = files.jobs.filter { !$0.finished }.count
        let transfers: LocalizedStringKey = going > 0 ? "Transfers (\(going))" : "Transfers"
        return QSegmented(
            choices: [
                QChoice(value: FilesTab.pc.rawValue, title: "PC", id: "files_tab_pc"),
                QChoice(value: FilesTab.transfers.rawValue, title: transfers, id: "files_tab_transfers"),
            ],
            selected: tab.rawValue
        ) { tab = FilesTab(rawValue: $0) ?? .pc }
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
    }

    /// Connecting, or why the session did not start (files only: no picture under this screen says it).
    private var stageView: some View {
        let stopped = engine.session.stage == "failed" || engine.session.stage == "busy"
        return VStack(spacing: 12) {
            if !stopped { ProgressView().tint(Q.gold) }
            Text(verbatim: stageText).font(.system(size: 15)).foregroundColor(Q.nightText)
                .multilineTextAlignment(.center)
                .accessibilityIdentifier("stage")
            if stopped {
                // "Always through a relay server" and no relay could carry it: the direct way, this once, at the
                // person's tap (the switch stays on for the next sessions).
                if engine.session.stage == "failed" && engine.session.noRelay {
                    GoldButton(title: "Connect directly this once") {
                        engine.connect(device, directOnce: true, filesOnly: true)
                    }
                    .frame(width: 240)
                    .accessibilityIdentifier("direct_once")
                }
                GoldButton(title: "Back") { engine.disconnect() }.frame(width: 200)
            }
        }
        .padding(24)
        // Another device of the account has the PC: asked whether to take control (Cancel: it keeps it).
        .takeOverAlert(
            controller: engine.session.controller,
            isPresented: Binding(
                get: { engine.filesOnly && engine.session.stage == "busy" && engine.session.mayTakeOver },
                set: { _ in }),
            onCancel: { engine.disconnect() },
            onTakeOver: { engine.connect(device, takeOver: true, filesOnly: true) })
    }

    private var stageText: String {
        switch engine.session.stage {
        case "failed":
            if engine.session.noRelay {
                return NSLocalizedString("No relay server can carry this session now, and “Always through a relay server” is on.", comment: "")
            }
            return String(format: NSLocalizedString("Could not connect: %@", comment: ""), engine.session.message)
        case "busy":
            if engine.session.controller.isEmpty {
                return String(format: NSLocalizedString("%@ is in a session with someone helping from another account.",
                                                        comment: ""), device.name)
            }
            return String(format: NSLocalizedString("%@ is controlling %@ now.", comment: ""), engine.session.controller,
                          device.name)
        default:
            return String(format: NSLocalizedString("Connecting to %@…", comment: ""), device.name)
        }
    }

    // MARK: The PC's folders

    private var pcPage: some View {
        let listing = files.listing
        return VStack(spacing: 0) {
            here(listing)
            Group {
                if let listing = listing {
                    if !listing.error.isEmpty {
                        note("This folder can't be opened: \(listing.error)")
                    } else if listing.entries.isEmpty {
                        note("This folder is empty")
                    } else {
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(listing.entries) { entry in
                                    // The places (drives, the person's folders) are gone into, not fetched whole.
                                    EntryRow(entry: entry, chosen: selected.contains(entry.path),
                                             selectable: !listing.path.isEmpty,
                                             open: { go(entry.path) }, toggle: { toggle(entry.path) })
                                }
                            }
                        }
                        .accessibilityIdentifier("files_list")
                    }
                } else {
                    ProgressView().tint(Q.gold)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            actions(listing)
        }
    }

    /// Where the list is: the folder's name and full path, and the way up.
    private func here(_ listing: RemoteListing?) -> some View {
        HStack(spacing: 4) {
            if let listing = listing, !listing.path.isEmpty {
                FilesIcon(symbol: "chevron.left", label: "Up", id: "files_up") { go(listing.parent) }
            }
            VStack(alignment: .leading, spacing: 1) {
                Group {
                    if files.path.isEmpty { Text("This PC") } else { Text(verbatim: FileText.lastPart(files.path)) }
                }
                .font(.system(size: 15, weight: .bold))
                .foregroundColor(Q.nightText)
                .lineLimit(1)
                .accessibilityIdentifier("files_here")
                if !files.path.isEmpty {
                    Text(verbatim: files.path).font(.system(size: 11)).foregroundColor(Q.nightMuted)
                        .lineLimit(1).truncationMode(.head)
                }
            }
            .padding(.horizontal, 6)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 8)
        .frame(minHeight: 44)
    }

    /// What can be done here: the chosen ones to the phone, or the phone's photos or files up into this folder.
    private func actions(_ listing: RemoteListing?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if !selected.isEmpty {
                HStack {
                    Text("Selected: \(selected.count)").font(.system(size: 13)).foregroundColor(Q.nightText)
                    Spacer()
                    Button { selected = [] } label: {
                        Text("Clear").font(.system(size: 13, weight: .bold)).foregroundColor(Q.gold).padding(8)
                    }
                    .accessibilityIdentifier("files_clear_selection")
                }
                GoldButton(title: "Download to phone (\(selected.count))", action: download)
                    .accessibilityIdentifier("files_download")
            } else {
                Group {
                    if files.path.isEmpty {
                        Text("Into the PC's Downloads\\Queqiao folder")
                    } else {
                        Text("Into \(FileText.lastPart(files.path)) on the PC")
                    }
                }
                .font(.system(size: 12))
                .foregroundColor(Q.nightMuted)
                .lineLimit(1)
                let ready = listing.map { $0.error.isEmpty } ?? false
                HStack(spacing: 8) {
                    UploadButton(title: "Upload photos & videos", symbol: "photo.on.rectangle", enabled: ready) {
                        upload(.photos)
                    }
                    .accessibilityIdentifier("files_upload_photos")
                    UploadButton(title: "Upload files", symbol: "doc", enabled: ready) { upload(.documents) }
                        .accessibilityIdentifier("files_upload")
                }
            }
        }
        .padding(12)
        .background(Q.nightSelected.ignoresSafeArea(edges: .bottom))
    }

    private func go(_ path: String) {
        selected = []
        files.list(path)
    }

    private func toggle(_ path: String) {
        if selected.contains(path) { selected.remove(path) } else { selected.insert(path) }
    }

    /// The chosen files and folders to the phone, in the list's order; the transfers page shows them going.
    private func download() {
        let paths = files.listing?.entries.map(\.path).filter(selected.contains) ?? Array(selected)
        selected = []
        tab = .transfers
        files.fetch(paths)
    }

    private func upload(_ from: UploadSource) {
        uploadInto = files.path
        source = from
    }

    /// The picker for `source`; what is picked goes into `uploadInto`, and the transfers page shows it going.
    @ViewBuilder private func picker(_ source: UploadSource) -> some View {
        switch source {
        case .photos:
            PhotoPicker { providers in
                self.source = nil
                guard !providers.isEmpty else { return }
                files.sendPhotos(providers, into: uploadInto)
                tab = .transfers
            }
        case .documents:
            DocumentPicker { urls in
                self.source = nil
                guard !urls.isEmpty else { return }
                files.sendDocuments(urls, into: uploadInto)
                tab = .transfers
            }
        }
    }

    // MARK: The transfers

    private var transfersPage: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Files from the PC are saved in \(files.folderName)")
                .font(.system(size: 12)).foregroundColor(Q.nightMuted)
                .padding(.horizontal, 16).padding(.vertical, 4)
                .accessibilityIdentifier("files_saved_to")
            if files.moving && files.cellular {
                Text("On mobile data: watch your data use")
                    .font(.system(size: 12)).foregroundColor(Q.gold)
                    .padding(.horizontal, 16).padding(.bottom, 4)
            }
            if files.jobs.isEmpty {
                note("No transfers yet. Choose files on the PC to download, or upload files from the phone.")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(files.jobs.reversed())) { job in
                            JobRow(job: job, pause: { files.pause(job, job.state != "paused") },
                                   cancel: { cancelling = job })
                        }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .accessibilityIdentifier("transfers")
            }
            transferActions
        }
        .alert(item: $cancelling) { job in
            Alert(title: Text("Cancel \(job.name)?"),
                  primaryButton: .destructive(Text("Cancel transfer")) { files.cancel(job) },
                  secondaryButton: .cancel(Text("Keep transferring")))
        }
    }

    /// For all the transfers at once: pause, resume, cancel (asked first); the finished ones out of the list.
    private var transferActions: some View {
        let jobs = files.jobs
        let pausable = jobs.contains { !$0.finished && $0.canPause && $0.state != "paused" }
        let paused = jobs.contains { !$0.finished && $0.canPause && $0.state == "paused" }
        let going = jobs.contains { !$0.finished }
        let finished = jobs.contains { $0.finished }
        return HStack(spacing: 4) {
            if pausable { textButton("Pause all", id: "files_pause_all") { files.pauseAll(true) } }
            if paused { textButton("Resume all", id: "files_resume_all") { files.pauseAll(false) } }
            if going { textButton("Cancel all", id: "files_cancel_all") { cancellingAll = true } }
            Spacer(minLength: 0)
            if finished { textButton("Clear finished", id: "files_clear_finished") { files.clearFinished() } }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .alert("Cancel all transfers?", isPresented: $cancellingAll) {
            Button("Cancel all", role: .destructive) { files.cancelAll() }
            Button("Keep transferring", role: .cancel) {}
        }
    }

    private func textButton(_ title: LocalizedStringKey, id: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.system(size: 13, weight: .bold)).foregroundColor(Q.gold).padding(8)
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityIdentifier(id)
    }

    private func note(_ text: LocalizedStringKey) -> some View {
        Text(text).font(.system(size: 14)).foregroundColor(Q.nightMuted)
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
            .frame(maxHeight: .infinity, alignment: .top)
            .accessibilityIdentifier("files_note")
    }
}

/// One entry of a PC folder: a tap on a file chooses it, on a folder goes into it; the round mark at the right chooses
/// either (not in the places list).
private struct EntryRow: View {
    let entry: RemoteEntry
    let chosen: Bool
    let selectable: Bool
    let open: () -> Void
    let toggle: () -> Void

    var body: some View {
        HStack(spacing: 0) {
            Button(action: entry.isFile ? toggle : open) {
                HStack(spacing: 12) {
                    Image(systemName: icon)
                        .font(.system(size: 20))
                        .foregroundColor(entry.isFile ? Q.nightText : Q.gold)
                        .frame(width: 26)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: entry.label).font(.system(size: 14)).foregroundColor(Q.nightText)
                            .lineLimit(1).truncationMode(.middle)
                        if !details.isEmpty {
                            Text(verbatim: details).font(.system(size: 11)).foregroundColor(Q.nightMuted)
                        }
                    }
                    Spacer(minLength: 4)
                }
                .padding(.leading, 14)
                .padding(.vertical, 10)
                .contentShape(Rectangle())
            }
            .buttonStyle(PlainButtonStyle())
            .accessibilityIdentifier("file_row:\(entry.label)")
            if selectable {
                Button(action: toggle) {
                    ZStack {
                        Circle().fill(chosen ? Q.gold : Q.night)
                        Circle().stroke(chosen ? Q.gold : Q.nightMuted, lineWidth: 1.5)
                        if chosen {
                            Image(systemName: "checkmark").font(.system(size: 12, weight: .bold)).foregroundColor(Q.onGold)
                        }
                    }
                    .frame(width: 22, height: 22)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PlainButtonStyle())
                .accessibilityLabel(Text(verbatim: entry.label))
                .accessibilityAddTraits(chosen ? .isSelected : [])
                .accessibilityIdentifier("file_pick:\(entry.label)")
                .padding(.trailing, 6)
            } else if !entry.isFile {
                Image(systemName: "chevron.right")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundColor(Q.nightMuted)
                    .padding(.trailing, 18)
                    .accessibilityHidden(true)
            }
        }
        .background(chosen ? Q.nightSelected : Q.night)
    }

    private var icon: String {
        switch entry.kind {
        case "file": return "doc"
        case "drive": return "internaldrive"
        default: return "folder"
        }
    }

    /// A file's size and when it was last changed.
    private var details: String {
        var parts: [String] = []
        if entry.isFile { parts.append(FileText.size(entry.size)) }
        if entry.modified > 0 { parts.append(FileText.date(entry.modified)) }
        return parts.joined(separator: " · ")
    }
}

/// One transfer: which way, its name, how far it got or how it ended; pause and cancel while it goes; a received file
/// opened (or saved to Photos, a picture or video) once it came.
private struct JobRow: View {
    let job: TransferJob
    let pause: () -> Void
    let cancel: () -> Void

    var body: some View {
        let failed = job.state == "failed"
        VStack(spacing: 6) {
            HStack(spacing: 10) {
                Image(systemName: job.sending ? "arrow.up.circle" : "arrow.down.circle")
                    .font(.system(size: 20))
                    .foregroundColor(failed ? Q.danger : Q.gold)
                    .frame(width: 26)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: job.name).font(.system(size: 14)).foregroundColor(Q.nightText)
                        .lineLimit(1).truncationMode(.middle)
                    Text(verbatim: FileText.jobLine(job)).font(.system(size: 11))
                        .foregroundColor(failed ? Q.danger : Q.nightMuted)
                        .lineLimit(2)
                        .accessibilityIdentifier("transfer_state:\(job.name)")
                }
                Spacer(minLength: 4)
                if !job.finished && job.canPause {
                    let paused = job.state == "paused"
                    FilesIcon(symbol: paused ? "play.fill" : "pause.fill", label: paused ? "Resume" : "Pause",
                              id: "transfer_pause:\(job.name)", action: pause)
                }
                if !job.finished {
                    FilesIcon(symbol: "xmark", label: "Cancel", id: "transfer_cancel:\(job.name)", action: cancel)
                }
                if let file = received {
                    if FileViewer.isMedia(file) {
                        FilesIcon(symbol: "square.and.arrow.down", label: "Save to Photos",
                                  id: "transfer_photos:\(job.name)") { FileViewer.saveToPhotos(file) }
                    }
                    Button { FileViewer.open(file) } label: {
                        Text("Open").font(.system(size: 13, weight: .bold)).foregroundColor(Q.gold).padding(8)
                    }
                    .buttonStyle(PlainButtonStyle())
                    .accessibilityIdentifier("transfer_open:\(job.name)")
                }
            }
            if !job.finished {
                FilesProgress(fraction: job.fraction)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    /// The file that came, when it is one and still there (a folder that came is found in the Files app).
    private var received: String? {
        guard job.state == "done", !job.sending, let arrived = job.arrived else { return nil }
        var folder: ObjCBool = false
        guard FileManager.default.fileExists(atPath: arrived, isDirectory: &folder), !folder.boolValue else { return nil }
        return arrived
    }
}

/// A round icon button of the files screen (close, up, pause, cancel), labelled for VoiceOver.
private struct FilesIcon: View {
    let symbol: String
    let label: LocalizedStringKey
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 17, weight: .medium))
                .foregroundColor(Q.nightText)
                .frame(width: 40, height: 40)
                .contentShape(Circle())
        }
        .buttonStyle(PlainButtonStyle())
        .accessibilityLabel(Text(label))
        .accessibilityIdentifier(id)
    }
}

/// A gold button of the upload pair: its source's icon above a short title.
private struct UploadButton: View {
    let title: LocalizedStringKey
    let symbol: String
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: symbol).font(.system(size: 15, weight: .semibold)).accessibilityHidden(true)
                Text(title).font(.system(size: 15, weight: .bold)).lineLimit(2).minimumScaleFactor(0.8)
                    .multilineTextAlignment(.center)
            }
            .padding(.horizontal, 8)
            .frame(maxWidth: .infinity, minHeight: 46)
            .foregroundColor(Q.onGold)
            .background(enabled ? Q.gold : Q.disabled)
            .cornerRadius(8)
        }
        .disabled(!enabled)
    }
}

/// A transfer's progress: a gold bar on the chip colour.
private struct FilesProgress: View {
    let fraction: Double

    var body: some View {
        GeometryReader { size in
            ZStack(alignment: .leading) {
                Capsule().fill(Q.nightChip)
                Capsule().fill(Q.gold).frame(width: size.size.width * CGFloat(fraction))
            }
        }
        .frame(height: 4)
        .accessibilityElement()
        .accessibilityValue(Text(verbatim: "\(Int((fraction * 100).rounded())) %"))
    }
}

/// What the files have to say (`Files.note`), a few seconds at the bottom of the screen, over everything and taking no
/// touches. `shown` false leaves it to the window's own (one note shows once).
private struct FilesNotes: ViewModifier {
    @ObservedObject var files = Files.shared
    let shown: Bool

    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            ZStack {
                if shown, let note = files.note {
                    Text(verbatim: note.text)
                        .font(.system(size: 14))
                        .foregroundColor(Q.nightText)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 10)
                        .background(Q.nightChip.opacity(0.97))
                        .cornerRadius(10)
                        .padding(.horizontal, 24)
                        .padding(.bottom, 40)
                        .id(note.id)
                        .transition(.opacity)
                        .accessibilityIdentifier("files_toast")
                }
            }
            .allowsHitTesting(false)
            .animation(.easeOut(duration: 0.2), value: files.note)
        }
    }
}

extension View {
    /// The app's window: the files' notes at its bottom, and documents other apps give Queqiao (their share sheet's
    /// Queqiao, "Open in") sent to the open session's PC (`Files.openShared`).
    func filesHooks() -> some View {
        modifier(FilesNotes(shown: true)).onOpenURL { Files.shared.openShared($0) }
    }

    fileprivate func filesNotes(shown: Bool) -> some View {
        modifier(FilesNotes(shown: shown))
    }
}
