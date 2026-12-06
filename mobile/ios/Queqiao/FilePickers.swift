import Photos
import PhotosUI
import QuickLook
import SwiftUI
import UniformTypeIdentifiers

// The phone's side of the files screen in UIKit: the pickers of what goes to the PC, and what is done with a file that
// came (shown and shared, saved to Photos).

/// The photo library's picker (PHPicker: no permission asked, the person chooses what the app gets), any number of
/// photos and videos, as they were taken (no conversion); `picked` gets their providers, none when cancelled.
struct PhotoPicker: UIViewControllerRepresentable {
    let picked: ([NSItemProvider]) -> Void

    func makeUIViewController(context: Context) -> PHPickerViewController {
        var configuration = PHPickerConfiguration()
        configuration.selectionLimit = 0
        configuration.preferredAssetRepresentationMode = .current
        let picker = PHPickerViewController(configuration: configuration)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: PHPickerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(picked: picked) }

    /// The picker's delegate: hands the picks over.
    final class Coordinator: NSObject, PHPickerViewControllerDelegate {
        let picked: ([NSItemProvider]) -> Void

        init(picked: @escaping ([NSItemProvider]) -> Void) { self.picked = picked }

        func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
            picked(results.map(\.itemProvider))
        }
    }
}

/// The document picker (the Files app's places, iCloud Drive, other apps' providers), several documents at once, each
/// copied for the app (asCopy: Queqiao reads nothing in place); `picked` gets the copies, none when cancelled.
struct DocumentPicker: UIViewControllerRepresentable {
    let picked: ([URL]) -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
        picker.allowsMultipleSelection = true
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIDocumentPickerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(picked: picked) }

    /// The picker's delegate: hands the copies over.
    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        let picked: ([URL]) -> Void

        init(picked: @escaping ([URL]) -> Void) { self.picked = picked }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            picked(urls)
        }

        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
            picked([])
        }
    }
}

/// A file that came from the PC, on the phone: shown by QuickLook, whose share button opens it in another app or saves
/// it elsewhere (a kind it cannot show gets its name, size and that button); a picture or video saved to Photos.
enum FileViewer {
    /// QuickLook's data source, kept while it shows (QuickLook holds it weakly).
    private static var shown: PreviewSource?

    static func open(_ path: String) {
        guard let top = topController() else { return }
        let source = PreviewSource(url: URL(fileURLWithPath: path))
        shown = source
        let preview = QLPreviewController()
        preview.dataSource = source
        top.present(preview, animated: true)
    }

    /// A picture or a video, by its name: Photos may take it.
    static func isMedia(_ path: String) -> Bool {
        guard let type = UTType(filenameExtension: (path as NSString).pathExtension) else { return false }
        return type.conforms(to: .image) || type.conforms(to: .movie)
    }

    /// The file added to the photo library (asked once: adding only, the app never reads the library), and said how
    /// it went.
    static func saveToPhotos(_ path: String) {
        let url = URL(fileURLWithPath: path)
        let video = UTType(filenameExtension: url.pathExtension)?.conforms(to: .movie) == true
        let said: (Bool) -> Void = { saved in
            DispatchQueue.main.async {
                Files.shared.say(saved ? NSLocalizedString("Saved to Photos", comment: "")
                    : NSLocalizedString("Couldn't save it to Photos", comment: ""))
            }
        }
        PHPhotoLibrary.requestAuthorization(for: .addOnly) { status in
            guard status == .authorized || status == .limited else { return said(false) }
            PHPhotoLibrary.shared().performChanges({
                if video {
                    PHAssetChangeRequest.creationRequestForAssetFromVideo(atFileURL: url)
                } else {
                    PHAssetChangeRequest.creationRequestForAssetFromImage(atFileURL: url)
                }
            }) { saved, _ in said(saved) }
        }
    }

    /// What is on the screen now (the files screen, or a sheet over it): what QuickLook and the share sheet come over.
    private static func topController() -> UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let windows = scenes.flatMap(\.windows)
        var top = (windows.first(where: \.isKeyWindow) ?? windows.first)?.rootViewController
        while let over = top?.presentedViewController { top = over }
        return top
    }
}

/// QuickLook's one item: the file shown.
private final class PreviewSource: NSObject, QLPreviewControllerDataSource {
    let url: URL

    init(url: URL) { self.url = url }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem {
        url as NSURL
    }
}
