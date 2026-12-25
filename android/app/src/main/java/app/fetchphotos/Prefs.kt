package app.fetchphotos

import android.content.Context
import java.security.SecureRandom

/** Small persistent settings: the camera's Wi-Fi and our PTP/IP GUID. */
class Prefs(context: Context) {
    private val sp = context.getSharedPreferences("fetch-photos", Context.MODE_PRIVATE)

    var ssid: String
        get() = sp.getString("ssid", "") ?: ""
        set(v) = sp.edit().putString("ssid", v).apply()

    var password: String
        get() = sp.getString("password", "") ?: ""
        set(v) = sp.edit().putString("password", v).apply()

    /** A stable 16-byte GUID so the camera sees the same phone every time. */
    val guid: ByteArray
        get() {
            val hex = sp.getString("guid", null)
            if (hex != null && hex.length == 32) {
                return ByteArray(16) { i -> hex.substring(i * 2, i * 2 + 2).toInt(16).toByte() }
            }
            val g = ByteArray(16).also { SecureRandom().nextBytes(it) }
            sp.edit().putString("guid", g.joinToString("") { "%02x".format(it) }).apply()
            return g
        }
}
