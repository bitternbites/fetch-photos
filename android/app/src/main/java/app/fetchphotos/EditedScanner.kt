package app.fetchphotos

import android.content.ContentUris
import android.content.Context
import android.media.ExifInterface
import android.provider.MediaStore
import org.json.JSONArray
import org.json.JSONObject

/**
 * Finds the photos Lightcraft exported into the gallery and reads their capture time
 * and camera model, so the engine can mark the camera files that were already edited.
 */
object EditedScanner {
    private class Seen(val modified: Long, val photo: JSONObject)

    // Exif read once per file version.
    private val cache = HashMap<Long, Seen>()

    class Result(val photos: JSONArray, val owners: Map<String, Int>)

    private fun isLightcraft(owner: String?, path: String?, name: String?): Boolean =
        listOf(owner, path, name).any { it?.contains("lightcraft", ignoreCase = true) == true }

    @Synchronized
    fun scan(context: Context): Result {
        val collection = MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL)
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
            MediaStore.Images.Media.RELATIVE_PATH,
            MediaStore.Images.Media.OWNER_PACKAGE_NAME,
            MediaStore.Images.Media.DATE_MODIFIED,
        )
        val photos = JSONArray()
        val owners = HashMap<String, Int>()
        val live = HashSet<Long>()
        context.contentResolver.query(collection, projection, null, null, null)?.use { c ->
            while (c.moveToNext()) {
                val id = c.getLong(0)
                val name = c.getString(1)
                val path = c.getString(2)
                val owner = c.getString(3)
                val modified = c.getLong(4)
                owners.merge(owner ?: "(unknown)", 1, Int::plus)
                if (owner == context.packageName || !isLightcraft(owner, path, name)) continue
                live.add(id)
                val known = cache[id]
                if (known != null && known.modified == modified) {
                    photos.put(known.photo)
                    continue
                }
                val photo = JSONObject().put("name", name ?: "")
                runCatching {
                    val uri = ContentUris.withAppendedId(collection, id)
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        val exif = ExifInterface(input)
                        photo.put("date", exif.getAttribute(ExifInterface.TAG_DATETIME_ORIGINAL) ?: "")
                        photo.put("model", exif.getAttribute(ExifInterface.TAG_MODEL) ?: "")
                    }
                }
                cache[id] = Seen(modified, photo)
                photos.put(photo)
            }
        }
        cache.keys.retainAll(live)
        return Result(photos, owners)
    }
}
