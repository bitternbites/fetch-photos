package app.fetchphotos

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import java.net.Inet4Address

/**
 * Keeps the phone on the camera's Wi-Fi Direct network without making it the default route,
 * then binds this process to it so every socket (including the Rust ones) goes to the camera
 * even though the network has no internet. Mobile data stays available to other apps.
 */
class CameraNetwork(context: Context, private val deviceName: String = "camera") {
    interface Listener {
        fun onNetworkReady(network: Network)
        fun onNetworkFailed(reason: String)
        fun onNetworkLost()
    }

    private val cm = context.getSystemService(ConnectivityManager::class.java)
    private var callback: ConnectivityManager.NetworkCallback? = null

    @Volatile
    var network: Network? = null
        private set

    /** Asks Android to join the camera's SSID. Android shows a one-time confirmation dialog. */
    fun requestBySsid(ssid: String, password: String, listener: Listener) {
        release()
        val spec = WifiNetworkSpecifier.Builder()
            .setSsid(ssid)
            .apply { if (password.isNotEmpty()) setWpa2Passphrase(password) }
            .build()
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .setNetworkSpecifier(spec)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(n: Network) {
                network = n
                cm.bindProcessToNetwork(n)
                listener.onNetworkReady(n)
            }

            override fun onUnavailable() {
                listener.onNetworkFailed("no $deviceName Wi-Fi found, or the request was refused")
            }

            override fun onLost(n: Network) {
                if (n == network) {
                    network = null
                    cm.bindProcessToNetwork(null)
                    listener.onNetworkLost()
                }
            }
        }
        callback = cb
        cm.requestNetwork(request, cb, 60_000)
    }

    /** Uses a Wi-Fi network the phone already joined in system settings. */
    fun useCurrentWifi(): Network? {
        release()
        @Suppress("DEPRECATION")
        val n = cm.allNetworks.firstOrNull { net ->
            cm.getNetworkCapabilities(net)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
        } ?: return null
        network = n
        cm.bindProcessToNetwork(n)
        return n
    }

    /** The camera is the Wi-Fi Direct group owner, so it is the gateway / DHCP server. */
    fun cameraAddressGuess(): String? {
        val n = network ?: return null
        val lp = cm.getLinkProperties(n) ?: return null
        if (Build.VERSION.SDK_INT >= 30) {
            val dhcp = lp.dhcpServerAddress
            if (dhcp is Inet4Address) return dhcp.hostAddress
        }
        return lp.routes
            .mapNotNull { it.gateway }
            .firstOrNull { it is Inet4Address && !it.isAnyLocalAddress }
            ?.hostAddress
    }

    fun release() {
        callback?.let { runCatching { cm.unregisterNetworkCallback(it) } }
        callback = null
        if (network != null) cm.bindProcessToNetwork(null)
        network = null
    }
}
