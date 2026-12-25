package app.fetchphotos

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Binder
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import android.util.LruCache
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.Executors

data class Item(
    val handle: Int,
    /** False until the camera has sent this file's details (loaded page by page). */
    val loaded: Boolean,
    val filename: String,
    val size: Long,
    val sizeKnown: Boolean,
    val captureDate: String,
    val saved: Boolean,
    /** Marked to be deleted on the camera, and left out of the grid. */
    val hidden: Boolean = false,
    /** A Lightcraft export of this photo is in the gallery. */
    val edited: Boolean,
    val queued: Boolean,
    val thumb: Boolean,
    /** Neighbouring items with the same number are one group (a burst or one scene). */
    val group: Int,
    /** The camera refused to delete this file. */
    val deleteRefused: Boolean = false,
)

/** One photo to print, with how it goes on the paper, as set in the preview. */
data class PrintJob(
    val path: String,
    val name: String,
    /** True: fill the paper and crop; false: the whole photo on white. */
    val fill: Boolean = false,
    val focusX: Float = 0.5f,
    val focusY: Float = 0.5f,
) {
    fun layoutJson(): JSONObject =
        if (fill) JSONObject().put("mode", "fill").put("focusX", focusX.toDouble()).put("focusY", focusY.toDouble())
        else JSONObject().put("mode", "fit")
}

/** The photo shown large: how much of it has arrived, and its file once it all has. */
data class PreviewState(
    val handle: Int,
    val percent: Int,
    val path: String?,
    val error: Words,
)

data class ViewState(
    val status: Words = Words("not_connected"),
    val progress: Words = Words(),
    val connected: Boolean = false,
    val wantOnline: Boolean = false,
    val busy: Boolean = false,
    val total: Int = 0,
    val items: List<Item> = emptyList(),
    val version: Long = 0,
    val printStatus: Words = Words(),
    val printBusy: Boolean = false,
    /** The camera lists DeleteObject in this session. */
    val canDelete: Boolean = false,
    val deleting: Int = 0,
    val preview: PreviewState? = null,
)

/**
 * Android side of the app. The Rust engine owns all transfer logic (Model-View-Update);
 * this service only does what needs Android APIs: the camera Wi-Fi binding, keeping the
 * process alive in the foreground, locks, the notification, and saving to the gallery.
 */
class TransferService : Service(), CameraNetwork.Listener {
    inner class LocalBinder : Binder() {
        val service: TransferService get() = this@TransferService
    }

    interface Listener {
        fun onStateChanged()
    }

    companion object {
        private const val TAG = "FetchPhotos"
        private const val CHANNEL = "transfer"
        private const val NOTIFICATION_ID = 1
        private const val POLL_MS = 400L
        private const val FALLBACK_HOST = "192.168.122.1"
    }

    @Volatile var view = ViewState()
        private set

    private val binder = LocalBinder()
    private val listeners = CopyOnWriteArraySet<Listener>()
    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor()
    private val scanner = Executors.newSingleThreadExecutor()
    private val bitmaps = LruCache<Int, Bitmap>(800)
    private val saving = HashSet<String>()
    private val logLines = ArrayDeque<String>()
    private lateinit var prefs: Prefs
    private lateinit var net: CameraNetwork
    private lateinit var printerNet: CameraNetwork
    private var wasPrinting = false
    private var engine = 0L
    private var itemsVersion = -1L
    private var lastSsid: String? = null
    private var lastPassword = ""
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var lastNotified = ""

    private val poller = object : Runnable {
        override fun run() {
            poll()
            main.postDelayed(this, POLL_MS)
        }
    }

    override fun onCreate() {
        super.onCreate()
        prefs = Prefs(this)
        net = CameraNetwork(this)
        printerNet = CameraNetwork(this, "printer")
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel(CHANNEL, getString(R.string.notification_channel), NotificationManager.IMPORTANCE_LOW))
        val version = runCatching { packageManager.getPackageInfo(packageName, 0).versionName }.getOrNull()
        log("Fetch Photos $version (Android ${Build.VERSION.RELEASE}, ${Build.MODEL})")
        engine = Native.engineStart(filesDir.absolutePath, prefs.guid, "Fetch Photos ${Build.MODEL}")
        main.post(poller)
        applyGrouping()
        rescanEdits()
    }

    /** Reads which photos Lightcraft exported and tells the engine (needs photo access). */
    fun rescanEdits() {
        val permission = if (Build.VERSION.SDK_INT >= 33) {
            android.Manifest.permission.READ_MEDIA_IMAGES
        } else {
            android.Manifest.permission.READ_EXTERNAL_STORAGE
        }
        if (checkSelfPermission(permission) != android.content.pm.PackageManager.PERMISSION_GRANTED) return
        scanner.execute {
            val result = try {
                EditedScanner.scan(this)
            } catch (e: Exception) {
                log("Lightcraft scan failed: $e")
                return@execute
            }
            val top = result.owners.entries.sortedByDescending { it.value }.take(8)
                .joinToString { "${it.key}=${it.value}" }
            log("Lightcraft exports: ${result.photos.length()} (gallery owners: $top)")
            main.post { dispatch(msg("edited") { put("photos", result.photos) }) }
        }
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        goForeground()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        main.removeCallbacks(poller)
        net.release()
        printerNet.release()
        releaseLocks(all = true)
        val e = engine
        engine = 0
        if (e != 0L) Thread { Native.engineStop(e) }.start()
        io.shutdown()
        scanner.shutdown()
        super.onDestroy()
    }

    fun addListener(l: Listener) {
        listeners.add(l)
    }

    fun removeListener(l: Listener) {
        listeners.remove(l)
    }

    fun logText(): String = synchronized(logLines) { logLines.joinToString("\n") }

    fun thumbBitmap(item: Item): Bitmap? {
        bitmaps.get(item.handle)?.let { return it }
        if (!item.thumb || engine == 0L) return null
        val bytes = Native.engineThumb(engine, item.handle) ?: return null
        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return null
        bitmaps.put(item.handle, bmp)
        return bmp
    }

    // ---------------------------------------------------------------- messages to the engine

    private fun dispatch(msg: JSONObject) {
        if (engine == 0L) return
        Native.engineDispatch(engine, msg.toString())?.let { log("dispatch error: $it") }
    }

    private fun msg(type: String, build: JSONObject.() -> Unit = {}): JSONObject =
        JSONObject().put("type", type).apply(build)

    private fun hosts(): JSONArray =
        JSONArray(listOfNotNull(net.cameraAddressGuess(), FALLBACK_HOST).distinct())

    fun connect(ssid: String, password: String, useCurrentWifi: Boolean) {
        goForeground()
        lastSsid = if (useCurrentWifi) null else ssid
        lastPassword = password
        dispatch(msg("connect"))
        if (useCurrentWifi) {
            val n = net.useCurrentWifi()
            if (n == null) log("no Wi-Fi network to use") else onNetworkReady(n)
        } else {
            net.requestBySsid(ssid, password, this)
        }
    }

    fun disconnect() {
        lastSsid = null
        dispatch(msg("disconnect"))
        net.release()
        dispatch(msg("network") { put("ready", false) })
        releaseLocks(all = true)
        stopForeground(STOP_FOREGROUND_REMOVE)
    }

    fun refresh() = dispatch(msg("refresh"))

    private var lastVisible = -1 to -1

    /** Tells the engine which positions are on screen, so it loads details for that page only. */
    fun visible(from: Int, to: Int) {
        if (lastVisible == (from to to)) return
        lastVisible = from to to
        dispatch(msg("visible") { put("from", from); put("to", to) })
    }

    fun cancel() = dispatch(msg("cancel"))

    /** Sends the saved grouping rules to the engine. */
    fun applyGrouping() {
        dispatch(msg("grouping") {
            put("enabled", prefs.groupEnabled)
            put("gapMs", prefs.groupGapMs)
            put("strictness", prefs.groupStrictness)
        })
    }

    /**
     * Prints these photos (copies in this app's storage) on the SELPHY: leaves the
     * camera's Wi-Fi, joins the printer's, and lets the engine print them one by one.
     */
    fun print(files: List<PrintJob>, paper: String, ssid: String, password: String) {
        if (files.isEmpty()) return
        goForeground()
        dispatch(msg("print") {
            put("paper", paper)
            put("files", JSONArray(files.map { JSONObject().put("path", it.path).put("name", it.name).put("layout", it.layoutJson()) }))
        })
        if (view.busy) return // the engine refuses while downloading
        lastSsid = null
        net.release()
        dispatch(msg("network") { put("ready", false) })
        if (printerNet.network != null) return
        printerNet.requestBySsid(ssid, password, object : CameraNetwork.Listener {
            override fun onNetworkReady(network: Network) {
                main.post {
                    log("printer Wi-Fi ready")
                    dispatch(msg("printerNetwork") { put("ready", true) })
                }
            }

            override fun onNetworkFailed(reason: String) {
                main.post {
                    log("printer Wi-Fi failed: $reason")
                    dispatch(msg("printerNetwork") { put("ready", false) })
                    dispatch(msg("cancelPrint"))
                }
            }

            override fun onNetworkLost() {
                main.post {
                    log("printer Wi-Fi lost")
                    dispatch(msg("printerNetwork") { put("ready", false) })
                }
            }
        })
    }

    fun cancelPrint() = dispatch(msg("cancelPrint"))

    /** Deletes exactly these files on the camera; the app has asked the user first. */
    fun delete(handles: Collection<Int>) {
        if (handles.isEmpty()) return
        dispatch(msg("delete") { put("handles", JSONArray(handles.toList())) })
    }

    /** Shows this photo large, reading its full file from the camera; null closes it. */
    fun preview(handle: Int?) = dispatch(msg("preview") { if (handle != null) put("handle", handle) })

    /** Hides these photos from the grid until they are deleted on the camera, or shows them again. */
    fun hide(handles: Collection<Int>, hidden: Boolean) {
        if (handles.isEmpty()) return
        dispatch(msg("hide") { put("handles", JSONArray(handles.toList())); put("hidden", hidden) })
    }

    fun download(handles: Collection<Int>) {
        if (handles.isEmpty()) return
        goForeground()
        dispatch(msg("download") { put("handles", JSONArray(handles.toList())) })
    }

    // ---------------------------------------------------------------- Wi-Fi callbacks

    override fun onNetworkReady(network: Network) {
        main.post {
            log("camera Wi-Fi ready")
            acquireMulticast()
            dispatch(msg("network") { put("ready", true); put("hosts", hosts()) })
        }
    }

    override fun onNetworkFailed(reason: String) {
        main.post {
            log("camera Wi-Fi failed: $reason")
            dispatch(msg("network") { put("ready", false) })
        }
    }

    override fun onNetworkLost() {
        main.post {
            log("camera Wi-Fi lost")
            dispatch(msg("network") { put("ready", false) })
            val ssid = lastSsid
            if (ssid != null && view.wantOnline) {
                // Ask Android to rejoin; the engine resumes the download when it is back.
                main.postDelayed({ if (lastSsid == ssid) net.requestBySsid(ssid, lastPassword, this) }, 2000)
            }
        }
    }

    // ---------------------------------------------------------------- polling the view

    private fun poll() {
        if (engine == 0L) return
        Native.engineLog(engine)?.lines()?.filter { it.isNotBlank() }?.forEach { log(it) }
        val json = Native.engineView(engine, itemsVersion) ?: return
        val o = JSONObject(json)
        var items = view.items
        if (o.has("items") && !o.isNull("items")) {
            itemsVersion = o.optLong("itemsVersion")
            items = parseItems(o.getJSONArray("items"))
        }
        val next = ViewState(
            status = Words.parse(o.optJSONObject("status")),
            progress = Words.parse(o.optJSONObject("progress")),
            connected = o.optBoolean("connected"),
            wantOnline = o.optBoolean("wantOnline"),
            busy = o.optBoolean("busy"),
            total = o.optInt("total"),
            items = items,
            version = o.optLong("version"),
            printStatus = Words.parse(o.optJSONObject("print")?.optJSONObject("status")),
            printBusy = o.optJSONObject("print")?.optBoolean("busy") == true,
            canDelete = o.optBoolean("canDelete"),
            deleting = o.optInt("deleting"),
            preview = o.optJSONObject("preview")?.let { p ->
                PreviewState(
                    handle = p.getInt("handle"),
                    percent = p.optInt("percent"),
                    path = if (p.isNull("path")) null else p.optString("path"),
                    error = Words.parse(p.optJSONObject("error")),
                )
            },
        )
        val changed = next != view
        view = next
        saveFinished(o.optJSONArray("finished"))
        if (next.busy || next.printBusy) acquireLocks() else releaseLocks(all = false)
        if (wasPrinting && !next.printBusy) {
            // Done printing: leave the printer's Wi-Fi so the phone gets its usual network back.
            printerNet.release()
            dispatch(msg("printerNetwork") { put("ready", false) })
        }
        wasPrinting = next.printBusy
        val text = say(if (next.printBusy) next.printStatus else next.progress.takeIf { it.key.isNotEmpty() } ?: next.status)
        if (text != lastNotified) {
            lastNotified = text
            notifyText(text)
        }
        if (changed) listeners.forEach { it.onStateChanged() }
    }

    private fun parseItems(a: JSONArray): List<Item> = List(a.length()) { i ->
        val o = a.getJSONObject(i)
        Item(
            handle = o.getInt("handle"),
            loaded = o.optBoolean("loaded", true),
            filename = o.optString("filename"),
            size = o.optLong("size"),
            sizeKnown = o.optBoolean("sizeKnown", true),
            captureDate = o.optString("captureDate"),
            saved = o.optBoolean("saved"),
            hidden = o.optBoolean("hidden"),
            edited = o.optBoolean("edited"),
            queued = o.optBoolean("queued"),
            thumb = o.optBoolean("thumb"),
            group = o.optInt("group"),
            deleteRefused = o.optBoolean("deleteRefused"),
        )
    }

    /** Moves each finished download into the gallery, then tells the engine. */
    private fun saveFinished(list: JSONArray?) {
        if (list == null) return
        for (i in 0 until list.length()) {
            val f = list.getJSONObject(i)
            val key = f.getString("key")
            if (!saving.add(key)) continue
            val path = f.getString("path")
            val name = f.getString("filename")
            io.execute {
                val reply = try {
                    MediaSaver.save(this, File(path), name)
                    File(path).delete()
                    log("saved $name to the gallery")
                    msg("gallerySaved") { put("key", key) }
                } catch (e: Exception) {
                    log("gallery save failed for $name: $e")
                    msg("galleryFailed") { put("key", key); put("error", e.message ?: e.toString()) }
                }
                main.post {
                    dispatch(reply)
                    // Keep the key a moment, so a view polled before the engine saw the
                    // reply does not save the same file twice.
                    main.postDelayed({ saving.remove(key) }, 3000)
                }
            }
        }
    }

    // ---------------------------------------------------------------- Android plumbing

    private fun log(line: String) {
        Log.i(TAG, line)
        val ts = SimpleDateFormat("HH:mm:ss", Locale.US).format(Date())
        synchronized(logLines) {
            logLines.addLast("$ts $line")
            while (logLines.size > 1000) logLines.removeFirst()
        }
    }

    private fun buildNotification(text: String): Notification {
        val pi = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle("Fetch Photos")
            .setContentText(text)
            .setContentIntent(pi)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    private fun goForeground() {
        val n = buildNotification(say(view.status))
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(NOTIFICATION_ID, n)
        }
    }

    private fun notifyText(text: String) {
        runCatching {
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification(text))
        }
    }

    private fun acquireMulticast() {
        if (multicastLock?.isHeld == true) return
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        multicastLock = wifi.createMulticastLock("fetch-photos-ssdp").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun acquireLocks() {
        if (wakeLock?.isHeld != true) {
            val pm = getSystemService(PowerManager::class.java)
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "fetch-photos:transfer").apply {
                setReferenceCounted(false)
                acquire(3 * 60 * 60 * 1000L)
            }
        }
        if (wifiLock?.isHeld != true) {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            @Suppress("DEPRECATION")
            wifiLock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "fetch-photos:transfer").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
    }

    private fun releaseLocks(all: Boolean) {
        if (wakeLock?.isHeld == true) runCatching { wakeLock?.release() }
        if (wifiLock?.isHeld == true) runCatching { wifiLock?.release() }
        if (all && multicastLock?.isHeld == true) runCatching { multicastLock?.release() }
    }
}
