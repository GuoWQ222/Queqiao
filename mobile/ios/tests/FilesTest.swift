// The files screen's reading of the core's events (Queqiao/FileModels.swift), tested with Swift on its own (no
// Simulator: on a Mac, or a Linux machine with Swift's toolchain and Foundation), as files.rs's tests write them, from
// the repository:
//   swiftc mobile/ios/Queqiao/FileModels.swift mobile/ios/tests/FilesTest.swift -o /tmp/files_test && /tmp/files_test
import Foundation

@main
struct FilesTest {
    static var failures = 0

    static func check(_ ok: Bool, _ what: String) {
        if !ok {
            print("FAILED: \(what)")
            failures += 1
        }
    }

    /// An event as Engine.readEvents gets it: JSON text read by JSONSerialization (numbers come as NSNumber).
    static func event(_ json: String) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] ?? [:]
    }

    static func main() {
        // A "transfers" event as files.rs's job_json writes it: one fetch done, one send going, one failed.
        let transfers = event("""
            {"transfers": [
              {"id": 1, "name": "report.pdf", "sending": false, "from": "C:\\\\share\\\\report.pdf",
               "to": "/var/mobile/Documents", "files": 1, "files_done": 1, "bytes": 50000, "bytes_done": 50000,
               "state": "done", "reason": "", "arrived": "/var/mobile/Documents/report.pdf", "can_pause": true},
              {"id": 2, "name": "IMG_1.HEIC", "sending": true, "from": "/tmp/Outbox/A/IMG_1.HEIC", "to": "",
               "files": 1, "files_done": 0, "bytes": 8000000000, "bytes_done": 2000000000, "state": "going",
               "reason": "", "arrived": null, "can_pause": true},
              {"id": 3, "name": "photos", "sending": false, "from": "D:\\\\photos", "to": "", "files": 12,
               "files_done": 3, "bytes": 0, "bytes_done": 0, "state": "failed", "reason": "the PC went away",
               "arrived": "", "can_pause": false}
            ]}
            """)
        let jobs = TransferJob.list(transfers["transfers"] as? [Any] ?? [])
        check(jobs.count == 3, "three jobs: \(jobs.count)")
        if jobs.count == 3 {
            let (done, going, failed) = (jobs[0], jobs[1], jobs[2])
            check(done.id == 1 && done.name == "report.pdf" && !done.sending, "the fetch: \(done)")
            check(done.arrived == "/var/mobile/Documents/report.pdf", "where it arrived: \(String(describing: done.arrived))")
            check(done.finished && done.fraction == 1, "done is finished and whole")
            check(going.sending && going.from == "/tmp/Outbox/A/IMG_1.HEIC", "the send's own path: \(going.from)")
            check(going.bytes == 8_000_000_000 && going.bytesDone == 2_000_000_000, "sizes past 32 bits")
            check(!going.finished && abs(going.fraction - 0.25) < 1e-9, "a quarter sent: \(going.fraction)")
            check(going.arrived == nil && failed.arrived == nil, "null and empty arrived read as none")
            check(failed.finished && failed.fraction == 0 && !failed.canPause, "failed: finished, nothing to pause")
            check(failed.files == 12 && failed.filesDone == 3, "a folder's files")
            check(FileText.jobLine(done) == "Done · 50.0 KB", "done's line: \(FileText.jobLine(done))")
            check(FileText.jobLine(going) == "2.00 GB of 8.00 GB", "going's line: \(FileText.jobLine(going))")
            check(FileText.jobLine(failed) == "Failed: the PC went away", "failed's line: \(FileText.jobLine(failed))")
        }
        check(TransferJob.list([]).isEmpty, "the session's end empties the list")

        // A "listing" event as listing_json writes it: the places (labels the last part) and a folder.
        let places = RemoteListing.of(event("""
            {"listing": {"path": "", "parent": "", "error": "", "entries": [
              {"name": "C:\\\\", "path": "C:\\\\", "label": "C:", "kind": "drive", "size": 0, "modified": 0},
              {"name": "C:\\\\Users\\\\me\\\\Desktop", "path": "C:\\\\Users\\\\me\\\\Desktop", "label": "Desktop",
               "kind": "place", "size": 0, "modified": 0}]}}
            """)["listing"] as? [String: Any] ?? [:])
        check(places.path.isEmpty && places.entries.count == 2, "the places: \(places)")
        check(places.entries.last?.label == "Desktop" && places.entries.last?.kind == "place", "a place's label")
        let folder = RemoteListing.of(event("""
            {"path": "C:\\\\Users\\\\me\\\\Desktop", "parent": "", "error": "",
             "entries": [{"name": "a.txt", "path": "C:\\\\Users\\\\me\\\\Desktop\\\\a.txt", "kind": "file",
                          "size": 1234, "modified": 1764000000}]}
            """))
        check(folder.parent.isEmpty && folder.entries.first?.isFile == true, "a folder's file")
        check(folder.entries.first?.label == "a.txt", "a missing label is the name")
        check(folder.entries.first?.size == 1234 && folder.entries.first?.modified == 1_764_000_000, "size and time")
        let unreadable = RemoteListing.of(event(#"{"path": "D:\\x", "parent": "D:\\", "error": "denied"}"#))
        check(unreadable.error == "denied" && unreadable.entries.isEmpty, "an unreadable folder")

        // Paths and sizes as the core's browse::last_part and Android's sizeText.
        check(FileText.lastPart("C:\\Users\\me\\Desktop") == "Desktop", "a Windows path's last part")
        check(FileText.lastPart("C:\\") == "C:", "a drive's last part")
        check(FileText.lastPart("/home/me/") == "me", "a Unix path's last part")
        check(FileText.lastPart("/") == "/", "the root stays")
        check(FileText.size(950) == "950 B" && FileText.size(12_345) == "12.3 KB", "small sizes")
        check(FileText.size(4_500_000) == "4.5 MB" && FileText.size(1_200_000_000) == "1.20 GB", "large sizes")

        print(failures == 0 ? "FILES_TEST_PASS" : "FILES_TEST_FAIL \(failures)")
        exit(failures == 0 ? 0 : 1)
    }
}
