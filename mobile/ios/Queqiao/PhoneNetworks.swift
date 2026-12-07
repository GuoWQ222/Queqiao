import Darwin
import Foundation
import Network

/// The phone's own networks, for the core (as the Android app's PhoneNetworks.kt). With them the core binds each of a
/// session's sockets, and its server connection, to one network (IP_BOUND_IF), so that with Wi-Fi and mobile data both
/// up the session goes on Wi-Fi while it works and keeps mobile data as a standby, its paths checked every few seconds
/// (1-3 MB an hour): when Wi-Fi stops, the session moves there at once, and back when Wi-Fi answers again (the user,
/// 2026-12-08: "yes, add the mobile data standby on iPhone"). Before, the iPhone went only as the system's routes said:
/// a session reached mobile data only after Wi-Fi had gone, by gathering anew there.
///
/// Which ones, in the order the core prefers them: those that reach the internet first (as the system finds: a Wi-Fi
/// without it after mobile data), each group in the system's own order (Wi-Fi and a cable before mobile data); Wi-Fi,
/// a cable and one mobile network, never a VPN; mobile data only while the system lets this app use it (Settings ›
/// Mobile Data › Queqiao off leaves it out, and no packet goes there).
final class PhoneNetworks {
    private static let kinds: [NWInterface.InterfaceType] = [.wifi, .wiredEthernet, .cellular]
    private let changed: ([[String: Any]]) -> Void
    private let all = NWPathMonitor()
    /// One monitor for each kind: whether a network of that kind reaches the internet, and (mobile data) its
    /// interface while Wi-Fi is the one in use.
    private let byKind = PhoneNetworks.kinds.map { NWPathMonitor(requiredInterfaceType: $0) }
    private var allPath: NWPath?
    private var kindPaths: [NWInterface.InterfaceType: NWPath] = [:]
    /// The list as last given to `changed`, as text: the same list is not given twice.
    private var sent: String?

    /// `changed`: the list as the core takes it ({"networks": list}), on the main queue, whenever it changes.
    init(changed: @escaping ([[String: Any]]) -> Void) {
        self.changed = changed
        all.pathUpdateHandler = { [weak self] path in
            self?.allPath = path
            self?.update()
        }
        all.start(queue: .main)
        for (kind, monitor) in zip(PhoneNetworks.kinds, byKind) {
            monitor.pathUpdateHandler = { [weak self] path in
                self?.kindPaths[kind] = path
                self?.update()
            }
            monitor.start(queue: .main)
        }
    }

    deinit {
        all.cancel()
        byKind.forEach { $0.cancel() }
    }

    private func update() {
        // Not before every monitor has said (the list would lack mobile data for a moment).
        guard let path = allPath, kindPaths.count == PhoneNetworks.kinds.count else { return }
        let works = { (type: NWInterface.InterfaceType) in self.kindPaths[type]?.status == .satisfied }
        // Mobile data only while this app may use it (its monitor is satisfied then).
        var interfaces = path.availableInterfaces.filter {
            $0.type == .wifi || $0.type == .wiredEthernet || ($0.type == .cellular && works(.cellular))
        }
        // A network may be missing from the system's own path while another is the one in use: its kind's monitor
        // names it.
        for kind in PhoneNetworks.kinds where works(kind) {
            if let other = kindPaths[kind]?.availableInterfaces.first(where: { $0.type == kind }),
               !interfaces.contains(where: { $0.name == other.name }) {
                interfaces.append(other)
            }
        }
        // Each once (the system lists one twice: a Mac's en0, 2026-12-08), those that reach the internet first, each
        // group in its order (a stable partition).
        var names = Set<String>()
        interfaces = interfaces.filter { names.insert($0.name).inserted }
        interfaces = interfaces.filter { works($0.type) } + interfaces.filter { !works($0.type) }
        let addresses = PhoneNetworks.addresses()
        var list: [[String: Any]] = []
        var mobileTaken = false
        for interface in interfaces {
            // One mobile network: a second SIM's adds nothing but checks.
            if interface.type == .cellular {
                if mobileTaken { continue }
                mobileTaken = true
            }
            guard let own = addresses[interface.name], !own.isEmpty else { continue }
            let kind = interface.type == .cellular ? "mobile" : interface.type == .wifi ? "wifi" : "ethernet"
            // Paid by the byte: mobile data, and a Wi-Fi the system calls expensive (another phone's hotspot).
            let metered = interface.type == .cellular || kindPaths[interface.type]?.isExpensive == true
            list.append(["handle": interface.index, "addresses": own, "kind": kind, "metered": metered])
        }
        let text = (try? JSONSerialization.data(withJSONObject: list, options: [.sortedKeys]))
            .flatMap { String(data: $0, encoding: .utf8) } ?? ""
        if text == sent { return }
        sent = text
        changed(list)
    }

    /// Each interface's addresses in use, by name: IPv4 and IPv6, not loopback, link-local or unspecified. The core
    /// takes the IPv6 address the system itself sends from on that network when it is one of them.
    static func addresses() -> [String: [String]] {
        var found: [String: [String]] = [:]
        var first: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&first) == 0, let start = first else { return found }
        defer { freeifaddrs(first) }
        var next: UnsafeMutablePointer<ifaddrs>? = start
        while let entry = next {
            next = entry.pointee.ifa_next
            let flags = Int32(entry.pointee.ifa_flags)
            guard flags & IFF_UP != 0, flags & IFF_RUNNING != 0, flags & IFF_LOOPBACK == 0,
                  let address = entry.pointee.ifa_addr else { continue }
            let family = Int32(address.pointee.sa_family)
            guard family == AF_INET || family == AF_INET6 else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let length = socklen_t(family == AF_INET ? MemoryLayout<sockaddr_in>.size : MemoryLayout<sockaddr_in6>.size)
            guard getnameinfo(address, length, &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let text = String(cString: host)
            guard usable(text) else { continue }
            found[String(cString: entry.pointee.ifa_name), default: []].append(text)
        }
        return found
    }

    /// An address a session may use: not link-local (fe80::/10 carries a "%" scope; 169.254/16), loopback or
    /// unspecified.
    static func usable(_ text: String) -> Bool {
        if text.contains("%") || text.hasPrefix("169.254.") || text.hasPrefix("127.") { return false }
        let lower = text.lowercased()
        if lower.hasPrefix("fe8") || lower.hasPrefix("fe9") || lower.hasPrefix("fea") || lower.hasPrefix("feb") {
            return false
        }
        return text != "0.0.0.0" && text != "::" && text != "::1"
    }
}
