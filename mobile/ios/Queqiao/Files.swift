import SwiftUI

/// The session's files (the core's files.rs): the PC's folders, the transfers both ways. To be written.
final class Files: ObservableObject {
    static let shared = Files()

    /// A new session (or help) begins: what the last one listed and moved is gone.
    func sessionStarting() {}

    /// An event of the core: true when it is the files' own (nothing else handles it then).
    func onEvent(_ event: [String: Any]) -> Bool { false }
}

/// The files screen over the session (its Files tile), or the whole session for files only (`Engine.filesOnly`).
struct FilesView: View {
    let device: Device
    /// Leaves the screen: back to the picture, or, for files only, the end of the session.
    let close: () -> Void

    var body: some View {
        VStack {
            Text(device.name)
            Button("Close", action: close)
        }
    }
}
