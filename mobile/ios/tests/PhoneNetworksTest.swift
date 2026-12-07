// The phone's networks for the core (Queqiao/PhoneNetworks.swift), tested with Swift on its own on a Mac (no
// Simulator: Network.framework and getifaddrs are the same there), from the repository:
//   swiftc mobile/ios/Queqiao/PhoneNetworks.swift mobile/ios/tests/PhoneNetworksTest.swift -o /tmp/phone_networks_test &&
//   /tmp/phone_networks_test
// A Mac has no mobile data (an iPad without a SIM neither): the list must still come, without it.
import Darwin
import Foundation

@main
struct PhoneNetworksTest {
    static var failures = 0

    static func check(_ ok: Bool, _ what: String) {
        if !ok {
            print("FAILED: \(what)")
            failures += 1
        }
    }

    static func main() {
        // Addresses a session may use.
        for text in ["192.168.1.7", "10.141.20.9", "2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11", "fd7a:115c:a1e0::1"] {
            check(PhoneNetworks.usable(text), "\(text) usable")
        }
        for text in ["fe80::1%en0", "FE80::1", "febf::1", "169.254.3.4", "127.0.0.1", "0.0.0.0", "::", "::1"] {
            check(!PhoneNetworks.usable(text), "\(text) not usable")
        }
        // This machine's own addresses, by interface: none link-local or loopback.
        let addresses = PhoneNetworks.addresses()
        check(addresses["lo0"] == nil, "no loopback interface")
        for (name, list) in addresses {
            check(!list.isEmpty && list.allSatisfy(PhoneNetworks.usable), "\(name): \(list)")
        }
        // The list as the core gets it, from the system's monitors.
        var lists: [[[String: Any]]] = []
        let networks = PhoneNetworks { lists.append($0) }
        let until = Date().addingTimeInterval(3)
        while lists.isEmpty && Date() < until {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        // Changes later: the same list is not given twice.
        RunLoop.main.run(until: Date().addingTimeInterval(1))
        _ = networks
        check(lists.count == 1, "one list, given once (\(lists.count))")
        guard let list = lists.first else {
            print("FAILED: no list")
            exit(1)
        }
        print("networks: \(list)")
        check(!list.isEmpty, "this Mac's network listed")
        let handles = list.map { $0["handle"] as? Int ?? 0 }
        check(Set(handles).count == handles.count, "each network once (the system lists en0 twice)")
        for network in list {
            let handle = network["handle"] as? Int ?? 0
            var name = [CChar](repeating: 0, count: Int(IF_NAMESIZE) + 1)
            let found = if_indextoname(UInt32(handle), &name) != nil
            check(found, "handle \(handle) is an interface's index")
            let interface = found ? String(cString: name) : ""
            let own = network["addresses"] as? [String] ?? []
            check(!own.isEmpty && own == addresses[interface], "\(interface): its own addresses \(own)")
            let kind = network["kind"] as? String ?? ""
            check(["wifi", "ethernet"].contains(kind), "\(interface): kind \(kind) (no mobile data on a Mac)")
            check(network["metered"] as? Bool == false, "\(interface): not metered")
        }
        // As the core reads it.
        let data = try? JSONSerialization.data(withJSONObject: ["networks": list])
        check(data != nil, "the list is JSON")
        if failures > 0 {
            print("\(failures) failed")
            exit(1)
        }
        print("PhoneNetworksTest: all passed")
    }
}
