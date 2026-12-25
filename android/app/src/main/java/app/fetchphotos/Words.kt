package app.fetchphotos

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/**
 * A message from the engine: a key that names a `core_` string resource, and the
 * arguments to fill in by position, each plain text or another message.
 */
data class Words(val key: String = "", val args: List<Any> = emptyList()) {
    companion object {
        fun parse(o: Any?): Words {
            if (o !is JSONObject) return Words()
            val a = o.optJSONArray("args") ?: JSONArray()
            return Words(
                key = o.optString("key"),
                args = List(a.length()) { i ->
                    when (val v = a.get(i)) {
                        is JSONObject -> parse(v)
                        else -> v.toString()
                    }
                },
            )
        }
    }
}

/** Says `w` in the app's language; an unknown key shows as the key itself. */
fun Context.say(w: Words): String {
    if (w.key.isEmpty()) return ""
    val args = w.args.map { if (it is Words) say(it) else it }.toTypedArray()
    // The engine names messages at run time, so they are looked up by name.
    @Suppress("DiscouragedApi")
    val id = resources.getIdentifier("core_${w.key}", "string", packageName)
    return if (id == 0) "${w.key} ${args.joinToString()}" else getString(id, *args)
}
