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

    /** The SELPHY's own Wi-Fi (QX20-xxxx) and its password from the label in the cassette door. */
    var printerSsid: String
        get() = sp.getString("printerSsid", "") ?: ""
        set(v) = sp.edit().putString("printerSsid", v).apply()

    var printerPassword: String
        get() = sp.getString("printerPassword", "") ?: ""
        set(v) = sp.edit().putString("printerPassword", v).apply()

    /** "card" or "square". */
    var paper: String
        get() = sp.getString("paper", "card") ?: "card"
        set(v) = sp.edit().putString("paper", v).apply()

    /** Group neighbouring shots in the grid. */
    var groupEnabled: Boolean
        get() = sp.getBoolean("groupEnabled", true)
        set(v) = sp.edit().putBoolean("groupEnabled", v).apply()

    /** Shots this close in time are one burst. */
    var groupGapMs: Long
        get() = sp.getLong("groupGapMs", 2_000)
        set(v) = sp.edit().putLong("groupGapMs", v).apply()

    /** "loose", "normal" or "strict": how alike thumbnails must be to stay in one group. */
    var groupStrictness: String
        get() = sp.getString("groupStrictness", "normal") ?: "normal"
        set(v) = sp.edit().putString("groupStrictness", v).apply()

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
