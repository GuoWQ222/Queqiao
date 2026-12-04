package com.queqiao.app

import android.net.ConnectivityManager
import android.net.LinkAddress
import android.net.NetworkCapabilities
import android.system.OsConstants
import org.json.JSONArray
import org.json.JSONObject

/**
 * The phone's own networks, for the core: Android 10 and later refuse an app /proc/net, where the core reads them on
 * Linux. With them the core binds the session's sockets (and its server connection) to a real network, past a VPN
 * or a proxy app when that app lets apps past it (VpnService's allowBypass), so a tablet on the same Wi-Fi as the PC
 * reaches it directly. Before, it offered only the proxy's tunnel address and went through a relay (a user,
 * 2026-12-04: a proxy app on, "relayed through Guangzhou" on the same Wi-Fi as the PC).
 *
 * Which ones, in the order the core prefers them: never a VPN; first those Android checked as reaching the internet
 * (validated), so that no connection waits on a Wi-Fi without it; Ethernet, then Wi-Fi, then one mobile network (a
 * second SIM or a carrier's extra network for MMS adds nothing but checks).
 *
 * Wi-Fi and mobile data both up (the user, 2026-12-04: "Fold it into this change, including the mobile-data notice"),
 * as a PC with two networks (docs/DESIGN.md, "Two networks at once"): the session goes on Wi-Fi while it works; the
 * mobile network is a standby, its paths checked every few seconds (1-3 MB an hour), so that when Wi-Fi stops the
 * session moves there at once, and back when Wi-Fi answers again. The server connection follows the first network
 * that has been up 3 s, at most once in 30 s. Which network the session is on comes back with its path; the app's
 * mobile-data notice follows it.
 */
object PhoneNetworks {
    /** What the core is told ({"networks": list}), and whether a VPN or a proxy app holds the phone's traffic. */
    class Seen(val list: JSONArray, val vpn: Boolean)

    private class Found(val kind: Int, val validated: Boolean, val entry: JSONObject)

    /** The kinds as the core names them, by `Found.kind`. */
    private val KINDS = arrayOf("ethernet", "wifi", "mobile")

    fun seen(manager: ConnectivityManager): Seen? {
        @Suppress("DEPRECATION")
        val all = try {
            manager.allNetworks
        } catch (_: Exception) {
            return null
        }
        var vpn = false
        val found = mutableListOf<Found>()
        for (network in all) {
            val capabilities = try {
                manager.getNetworkCapabilities(network)
            } catch (_: Exception) {
                null
            } ?: continue
            if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                vpn = true
                continue
            }
            if (!capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue
            val kind = when {
                capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> 0
                capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> 1
                capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> 2
                else -> continue
            }
            val link = try {
                manager.getLinkProperties(network)
            } catch (_: Exception) {
                null
            } ?: continue
            // A temporary IPv6 address first: the core takes the first public one (as it picks on Linux).
            val addresses = JSONArray()
            link.linkAddresses
                .filter(::usable)
                .sortedBy { if (it.flags and OsConstants.IFA_F_TEMPORARY != 0) 0 else 1 }
                .forEach { address -> address.address.hostAddress?.let { addresses.put(it) } }
            if (addresses.length() == 0) continue
            val validated = capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            val metered = !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
            val entry = JSONObject()
                .put("handle", network.networkHandle)
                .put("addresses", addresses)
                .put("kind", KINDS[kind])
                .put("metered", metered)
            found += Found(kind, validated, entry)
        }
        val ordered = found.sortedWith(compareBy({ !it.validated }, { it.kind }))
        val mobile = ordered.firstOrNull { it.kind == 2 }
        val own = ordered.filter { it.kind < 2 || it === mobile }
        return Seen(JSONArray().apply { own.forEach { put(it.entry) } }, vpn)
    }

    /** An address of the network's own that is in use: not link-local, loopback or multicast, nor deprecated or new. */
    private fun usable(address: LinkAddress): Boolean {
        val ip = address.address
        val unsettled = OsConstants.IFA_F_DEPRECATED or OsConstants.IFA_F_TENTATIVE or OsConstants.IFA_F_DADFAILED
        return !ip.isLinkLocalAddress && !ip.isLoopbackAddress && !ip.isMulticastAddress && !ip.isAnyLocalAddress &&
            address.flags and unsettled == 0
    }
}
