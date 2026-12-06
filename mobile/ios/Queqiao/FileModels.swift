import Foundation

// What the core's files.rs reports, as the files screen shows it: the transfers and the PC's folders, read from its
// "transfers" and "listing" events, and the words for sizes and a transfer's progress. Foundation only, so that
// tests/FilesTest.swift builds it with Swift alone (no Simulator).

/// One transfer as the core reports it: a file or folder sent or fetched, and how far it got.
struct TransferJob: Identifiable, Equatable {
    let id: Int
    let name: String
    /// The phone sends it (false: it comes to the phone).
    let sending: Bool
    /// Where it comes from and goes to, as each side writes paths: for what the phone sends, `from` is the path the app
    /// gave ("send_files"), which tells the app when its copy may go.
    let from: String
    let to: String
    let files: Int
    let filesDone: Int
    let bytes: Int64
    let bytesDone: Int64
    /// waiting, going, paused, done, failed, cancelled.
    let state: String
    let reason: String
    /// Received: the file, or the folder it came in, on the phone.
    let arrived: String?
    let canPause: Bool

    var finished: Bool { state == "done" || state == "failed" || state == "cancelled" }

    /// 0...1 of the bytes (a finished job without bytes counts whole).
    var fraction: Double {
        if bytes > 0 { return min(max(Double(bytesDone) / Double(bytes), 0), 1) }
        return state == "done" ? 1 : 0
    }

    /// One job of the "transfers" event; missing fields read as empty, zero or false.
    static func of(_ o: [String: Any]) -> TransferJob {
        let arrived = o["arrived"] as? String
        return TransferJob(
            id: FileText.int(o["id"]),
            name: o["name"] as? String ?? "",
            sending: o["sending"] as? Bool ?? false,
            from: o["from"] as? String ?? "",
            to: o["to"] as? String ?? "",
            files: FileText.int(o["files"]),
            filesDone: FileText.int(o["files_done"]),
            bytes: FileText.int64(o["bytes"]),
            bytesDone: FileText.int64(o["bytes_done"]),
            state: o["state"] as? String ?? "",
            reason: o["reason"] as? String ?? "",
            arrived: arrived?.isEmpty == false ? arrived : nil,
            canPause: o["can_pause"] as? Bool ?? false
        )
    }

    /// The jobs of a "transfers" event, oldest first, as the core lists them.
    static func list(_ array: [Any]) -> [TransferJob] {
        array.compactMap { $0 as? [String: Any] }.map(TransferJob.of)
    }
}

/// One entry of a PC folder: its full path there (to list or fetch it) and what to show.
struct RemoteEntry: Identifiable, Equatable {
    let name: String
    let path: String
    let label: String
    /// file, folder, drive (C:\, /), place (Desktop, Documents, ...).
    let kind: String
    let size: Int64
    /// Seconds since 1970, 0 when unknown.
    let modified: Int64

    var id: String { path }
    var isFile: Bool { kind == "file" }
}

/// A PC folder as listed ("": its places); `error` says why it could not be read.
struct RemoteListing: Equatable {
    let path: String
    let parent: String
    let error: String
    let entries: [RemoteEntry]

    /// The "listing" event's object; an entry without a label shows its name.
    static func of(_ o: [String: Any]) -> RemoteListing {
        let entries = (o["entries"] as? [Any] ?? []).compactMap { $0 as? [String: Any] }.map { e -> RemoteEntry in
            let name = e["name"] as? String ?? ""
            let label = e["label"] as? String ?? ""
            return RemoteEntry(name: name, path: e["path"] as? String ?? "", label: label.isEmpty ? name : label,
                               kind: e["kind"] as? String ?? "", size: FileText.int64(e["size"]),
                               modified: FileText.int64(e["modified"]))
        }
        return RemoteListing(path: o["path"] as? String ?? "", parent: o["parent"] as? String ?? "",
                             error: o["error"] as? String ?? "", entries: entries)
    }
}

/// The words the files screen uses for sizes, paths and a transfer's progress.
enum FileText {
    /// A JSON number as the core sends it (JSONSerialization gives NSNumber), 0 when missing.
    static func int(_ value: Any?) -> Int { (value as? NSNumber)?.intValue ?? 0 }

    static func int64(_ value: Any?) -> Int64 { (value as? NSNumber)?.int64Value ?? 0 }

    /// A size as people read it: 950 B, 12.3 KB, 4.5 MB, 1.20 GB.
    static func size(_ bytes: Int64) -> String {
        let posix = Locale(identifier: "en_US_POSIX")
        switch bytes {
        case ..<1000: return "\(bytes) B"
        case ..<1_000_000: return String(format: "%.1f KB", locale: posix, Double(bytes) / 1e3)
        case ..<1_000_000_000: return String(format: "%.1f MB", locale: posix, Double(bytes) / 1e6)
        default: return String(format: "%.2f GB", locale: posix, Double(bytes) / 1e9)
        }
    }

    /// The last part of a PC path ("C:\Users\me\Desktop" -> "Desktop", "C:\" -> "C:"), as the core's
    /// browse::last_part.
    static func lastPart(_ path: String) -> String {
        var trimmed = Substring(path)
        while let last = trimmed.last, last == "/" || last == "\\" { trimmed = trimmed.dropLast() }
        if trimmed.isEmpty { return path }
        if let at = trimmed.lastIndex(where: { $0 == "/" || $0 == "\\" }) {
            let after = trimmed[trimmed.index(after: at)...]
            if !after.isEmpty { return String(after) }
        }
        return String(trimmed)
    }

    /// A job's line: its progress while it goes, else how it ended.
    static func jobLine(_ job: TransferJob) -> String {
        let sizes = job.bytes > 0
            ? String(format: NSLocalizedString("%@ of %@", comment: ""), size(job.bytesDone), size(job.bytes)) : ""
        let files = job.files > 1
            ? String(format: NSLocalizedString("%lld of %lld files", comment: ""), Int64(job.filesDone), Int64(job.files))
            : ""
        func joined(_ parts: [String]) -> String { parts.filter { !$0.isEmpty }.joined(separator: " · ") }
        switch job.state {
        case "done": return joined([NSLocalizedString("Done", comment: ""), size(job.bytes), files])
        case "failed": return String(format: NSLocalizedString("Failed: %@", comment: ""), job.reason)
        case "cancelled": return NSLocalizedString("Cancelled", comment: "")
        case "paused": return joined([NSLocalizedString("Paused", comment: ""), sizes, files])
        case "waiting": return NSLocalizedString("Waiting", comment: "")
        default: return joined([sizes, files])
        }
    }

    /// When a PC file was last changed, short, in the phone's language.
    static func date(_ seconds: Int64) -> String {
        dateFormat.string(from: Date(timeIntervalSince1970: TimeInterval(seconds)))
    }

    private static let dateFormat: DateFormatter = {
        let format = DateFormatter()
        format.dateStyle = .short
        format.timeStyle = .short
        return format
    }()
}
