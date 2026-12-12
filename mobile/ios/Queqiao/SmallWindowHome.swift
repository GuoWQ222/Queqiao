#if QUEQIAO_SIDELOAD
import UIKit

// Only for the separately self-signed IPA. Leave QUEQIAO_SIDELOAD undefined
// for public distributions. AVKit's standard PiP controls work without this.
@MainActor
enum SmallWindowHome {
    static func returnIfActive() {
        let app = UIApplication.shared
        let suspend = NSSelectorFromString("suspend")
        guard app.applicationState == .active, app.responds(to: suspend) else { return }
        _ = app.perform(suspend)
    }
}
#endif
