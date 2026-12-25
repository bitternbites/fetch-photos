package app.fetchphotos

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.compose.BackHandler
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.util.concurrent.Executors
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.distinctUntilChanged
import org.json.JSONObject

/** What the screen shows; replaced as a whole whenever the service reports a change. */
data class Snapshot(
    val status: String = "尚未連線",
    val progress: String = "",
    val connected: Boolean = false,
    val busy: Boolean = false,
    val items: List<Item> = emptyList(),
    val version: Int = 0,
    val printStatus: String = "",
    val printBusy: Boolean = false,
    val canDelete: Boolean = false,
)

class MainActivity : ComponentActivity(), TransferService.Listener {
    private var service: TransferService? = null
    private lateinit var prefs: Prefs

    private var snapshot by mutableStateOf(Snapshot())
    private var selected by mutableStateOf(setOf<Int>())
    private var showLog by mutableStateOf(false)
    private var showGrouping by mutableStateOf(false)
    private var showPrint by mutableStateOf(false)
    private var showDelete by mutableStateOf(false)
    private var deletePairs by mutableStateOf(true)
    // Photos picked for printing, shown in the preview until printed or cancelled.
    private var previewJobs by mutableStateOf<List<PrintJob>>(emptyList())
    private var printerSsid by mutableStateOf("")
    private var printerPassword by mutableStateOf("")
    private var paper by mutableStateOf("card")
    private val copier = Executors.newSingleThreadExecutor()

    // The system photo picker: no storage permission needed, and it shows Lightcraft
    // exports as well as downloaded photos.
    private val pickPhotos = registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(20)) { uris ->
        if (uris.isNotEmpty()) printPicked(uris)
    }
    // The group shown on its own, by the handle of its first photo.
    private var openGroup by mutableStateOf<Int?>(null)
    private var ssidInput by mutableStateOf("")
    private var passInput by mutableStateOf("")
    private var scanMessage by mutableStateOf("")

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            service = (binder as TransferService.LocalBinder).service.also { it.addListener(this@MainActivity) }
            onStateChanged()
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            service = null
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        prefs = Prefs(this)
        ssidInput = prefs.ssid
        passInput = prefs.password
        printerSsid = prefs.printerSsid
        printerPassword = prefs.printerPassword
        paper = prefs.paper
        setContent { ZvTheme { Screen() } }
        requestNeededPermissions()
        bindService(Intent(this, TransferService::class.java), connection, Context.BIND_AUTO_CREATE)
    }

    override fun onResume() {
        super.onResume()
        // Coming back from Lightcraft: pick up new exports.
        service?.rescanEdits()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        service?.rescanEdits()
    }

    override fun onDestroy() {
        service?.removeListener(this)
        runCatching { unbindService(connection) }
        super.onDestroy()
    }

    override fun onStateChanged() {
        val v = service?.view ?: return
        snapshot = Snapshot(
            status = v.status,
            progress = v.progress,
            connected = v.connected,
            busy = v.busy,
            items = v.items,
            version = snapshot.version + 1,
            printStatus = v.printStatus,
            printBusy = v.printBusy,
            canDelete = v.canDelete,
        )
        // Drop selections of files that are now saved, queued, or gone from the camera.
        val present = v.items.filter { it.loaded && !it.saved && !it.queued }.map { it.handle }.toSet()
        if (selected.any { it !in present }) selected = selected intersect present
    }

    /** Puts the whole log on the clipboard, so it can be pasted into a message. */
    private fun copyLog(text: String) {
        getSystemService(android.content.ClipboardManager::class.java)
            .setPrimaryClip(android.content.ClipData.newPlainText("Fetch Photos 記錄", text))
        // Android 13 and later show their own confirmation.
        if (Build.VERSION.SDK_INT < 33) {
            android.widget.Toast.makeText(this, "已複製記錄", android.widget.Toast.LENGTH_SHORT).show()
        }
    }

    private fun requestNeededPermissions() {
        val wanted = if (Build.VERSION.SDK_INT >= 33) {
            arrayOf(
                Manifest.permission.POST_NOTIFICATIONS,
                Manifest.permission.NEARBY_WIFI_DEVICES,
                Manifest.permission.READ_MEDIA_IMAGES,
            )
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.READ_EXTERNAL_STORAGE)
        }
        val missing = wanted.filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) requestPermissions(missing.toTypedArray(), 1)
    }

    private fun connect(ssid: String, pass: String, useCurrentWifi: Boolean) {
        prefs.ssid = ssid
        prefs.password = pass
        startForegroundService(Intent(this, TransferService::class.java))
        service?.connect(ssid, pass, useCurrentWifi)
    }

    /** Reads the QR code on the camera's Connect screen, fills in the Wi-Fi details and connects. */
    private fun scanCameraQr() {
        val options = GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .build()
        GmsBarcodeScanning.getClient(this, options).startScan()
            .addOnSuccessListener { barcode ->
                val json = barcode.rawValue?.let { Native.parseCameraQr(it) }
                if (json == null) {
                    scanMessage = "這不是相機的連線 QR Code"
                    return@addOnSuccessListener
                }
                val o = JSONObject(json)
                ssidInput = o.getString("ssid")
                passInput = o.getString("password")
                scanMessage = "已讀取 ${o.optString("model", "相機")} 的連線資料"
                connect(ssidInput, passInput, false)
            }
            .addOnFailureListener { e -> scanMessage = "掃描失敗：${e.message ?: e}" }
    }

    private fun startDownload() {
        val s = service ?: return
        if (selected.isEmpty()) return
        startForegroundService(Intent(this, TransferService::class.java))
        s.download(selected)
        selected = emptySet()
    }

    private fun toggle(handle: Int) {
        selected = if (handle in selected) selected - handle else selected + handle
    }

    private fun selectUnsaved() {
        val v = service?.view ?: return
        selected = selected + v.items.filter { it.loaded && !it.saved && !it.queued }.map { it.handle }
    }

    private fun openBatterySettings() {
        runCatching { startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }
    }

    @OptIn(ExperimentalMaterial3Api::class)
    @Composable
    private fun Screen() {
        val snap = snapshot
        Scaffold(
            topBar = {
                TopAppBar(
                    title = { Text("Fetch Photos") },
                    actions = {
                        TextButton(onClick = { showPrint = true }) { Text("列印") }
                        TextButton(onClick = { showGrouping = true }) { Text("分組") }
                        TextButton(onClick = { showLog = true }) { Text("記錄") }
                        TextButton(onClick = { openBatterySettings() }) { Text("電池") }
                    },
                )
            },
            floatingActionButton = {
                if (selected.isNotEmpty() && !snap.busy) {
                    ExtendedFloatingActionButton(onClick = { startDownload() }) {
                        Text("下載 ${selected.size} 個")
                    }
                }
            },
        ) { padding ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .padding(horizontal = 16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                StatusCard(snap)
                if (!snap.connected) {
                    ConnectForm()
                } else {
                    if (selected.isEmpty()) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilledTonalButton(onClick = { selectUnsaved() }) { Text("選未下載") }
                            TextButton(onClick = { service?.refresh() }) { Text("重新整理") }
                        }
                        Text(
                            "長按一張再拖曳，可以一次選很多張。",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("已選 ${selected.size} 個", style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                            OutlinedButton(onClick = { selected = emptySet() }) { Text("清除選取") }
                            TextButton(
                                enabled = snap.canDelete && !snap.busy,
                                onClick = { showDelete = true },
                            ) { Text("從相機刪除", color = if (snap.canDelete) MaterialTheme.colorScheme.error else Color.Unspecified) }
                        }
                        if (!snap.canDelete) {
                            Text(
                                "這台相機在手機連線模式不允許刪除照片。",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                Grid(snap)
            }
        }
        if (showGrouping) GroupingDialog()
        if (showPrint) PrintDialog()
        if (showDelete) DeleteDialog(snap)
        if (previewJobs.isNotEmpty()) PrintPreview()
        if (showLog) {
            val text = remember(showLog) { service?.logText().orEmpty().ifEmpty { "（沒有記錄）" } }
            AlertDialog(
                onDismissRequest = { showLog = false },
                confirmButton = { TextButton(onClick = { showLog = false }) { Text("關閉") } },
                dismissButton = { TextButton(onClick = { copyLog(text) }) { Text("複製記錄") } },
                title = { Text("連線記錄") },
                text = {
                    Text(
                        text,
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier
                            .heightIn(max = 420.dp)
                            .verticalScroll(rememberScrollState()),
                    )
                },
            )
        }
    }

    @Composable
    private fun StatusCard(snap: Snapshot) {
        Card(
            modifier = Modifier.fillMaxWidth(),
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.secondaryContainer),
        ) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(snap.status, style = MaterialTheme.typography.titleMedium)
                if (snap.progress.isNotEmpty()) {
                    Text(snap.progress, style = MaterialTheme.typography.bodyMedium)
                }
                if (snap.busy) {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                    TextButton(onClick = { service?.cancel() }, contentPadding = PaddingValues(0.dp)) {
                        Text("取消下載")
                    }
                }
                if (snap.connected) {
                    TextButton(onClick = { service?.disconnect() }, contentPadding = PaddingValues(0.dp)) {
                        Text("中斷連線")
                    }
                }
                if (snap.printStatus.isNotEmpty()) {
                    Text("列印：${snap.printStatus}", style = MaterialTheme.typography.bodyMedium)
                }
                if (snap.printBusy) {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                    TextButton(onClick = { service?.cancelPrint() }, contentPadding = PaddingValues(0.dp)) {
                        Text("取消列印")
                    }
                }
            }
        }
    }

    @Composable
    private fun ConnectForm() {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                "相機：MENU → 網路 → 智慧型手機連線 → 連線，然後掃描相機畫面上的 QR Code。",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(onClick = { scanCameraQr() }, modifier = Modifier.fillMaxWidth()) {
                Text("掃描相機 QR Code")
            }
            if (scanMessage.isNotEmpty()) {
                Text(scanMessage, style = MaterialTheme.typography.bodySmall)
            }
            Text(
                "或手動輸入相機顯示的 SSID 與密碼：",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedTextField(
                value = ssidInput,
                onValueChange = { ssidInput = it.trim() },
                label = { Text("SSID（例如 DIRECT-xxxx:ZV-E10）") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = passInput,
                onValueChange = { passInput = it },
                label = { Text("密碼") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { connect(ssidInput, passInput, false) }, enabled = ssidInput.isNotEmpty()) {
                    Text("用密碼連線")
                }
                OutlinedButton(onClick = { connect(ssidInput, passInput, true) }) {
                    Text("用目前的 Wi-Fi")
                }
            }
        }
    }

    @Composable
    private fun Grid(snap: Snapshot) {
        val groups = remember(snap.items) { groupsOf(snap.items) }
        val open = openGroup?.let { first -> groups.firstOrNull { it.first().handle == first } }
        if (open != null) {
            BackHandler { openGroup = null }
            GroupScreen(open, snap)
            return
        }
        // One continuous grid: a group takes one cell, its first photo with a +N badge.
        val position = remember(snap.items) { snap.items.withIndex().associate { (i, item) -> item.handle to i } }
        val state = rememberLazyGridState()
        ReportVisible(state, position)
        // Each cell selects every photo of its group.
        val cells = remember(groups) { groups.map { g -> g.filter(::pickable).map { it.handle } } }
        val cellOfKey = remember(groups) { groups.withIndex().associate { (i, g) -> g.first().handle as Any to i } }
        LazyVerticalGrid(
            state = state,
            columns = GridCells.Adaptive(minSize = 108.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
            contentPadding = PaddingValues(bottom = 96.dp),
            modifier = Modifier
                .fillMaxSize()
                .dragToSelect(state, cells, cellOfKey),
        ) {
            items(groups, key = { it.first().handle }) { g ->
                val cover = g.first()
                if (g.size == 1) {
                    Thumb(cover, cover.handle in selected, snap.version)
                } else {
                    val handles = g.map { it.handle }
                    Thumb(
                        cover,
                        isSelected = handles.any { it in selected },
                        version = snap.version,
                        more = g.size - 1,
                        // While selecting, a tap adds or removes the whole group.
                        onClick = {
                            if (selected.isEmpty()) {
                                openGroup = cover.handle
                            } else {
                                val pick = g.filter(::pickable).map { it.handle }
                                selected = if (pick.all { it in selected }) selected - pick.toSet() else selected + pick
                            }
                        },
                    )
                }
            }
        }
    }

    /** Tells the engine which list positions are on screen, so it loads only that page. */
    @Composable
    private fun ReportVisible(state: LazyGridState, position: Map<Int, Int>) {
        LaunchedEffect(state, position) {
            snapshotFlow {
                val shown = state.layoutInfo.visibleItemsInfo.mapNotNull { position[it.key as? Int] }
                (shown.minOrNull() ?: 0) to (shown.maxOrNull() ?: 0)
            }
                .distinctUntilChanged()
                .collect { (from, to) -> service?.visible(from, to) }
        }
    }

    /** One group's photos, opened from its cell; Back returns to the grid. */
    @Composable
    private fun GroupScreen(g: List<Item>, snap: Snapshot) {
        val newest = shortTime(g.first().captureDate)
        val oldest = shortTime(g.last().captureDate)
        val time = if (newest == oldest || oldest.isEmpty()) newest else "$oldest – ${newest.substringAfter(' ')}"
        val pickable = g.filter { it.loaded && !it.saved && !it.queued }.map { it.handle }
        val position = remember(snap.items) { snap.items.withIndex().associate { (i, item) -> item.handle to i } }
        val state = rememberLazyGridState()
        ReportVisible(state, position)
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                TextButton(onClick = { openGroup = null }) { Text("← 返回") }
                Column(modifier = Modifier.weight(1f)) {
                    Text("${g.size} 張", style = MaterialTheme.typography.titleSmall)
                    if (time.isNotEmpty()) {
                        Text(time, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                if (pickable.isNotEmpty()) {
                    val all = selected.containsAll(pickable)
                    TextButton(onClick = { selected = if (all) selected - pickable.toSet() else selected + pickable }) {
                        Text(if (all) "取消選取" else "選這組")
                    }
                }
            }
            val cells = remember(g) { g.map { if (pickable(it)) listOf(it.handle) else emptyList() } }
            val cellOfKey = remember(g) { g.withIndex().associate { (i, item) -> item.handle as Any to i } }
            LazyVerticalGrid(
                state = state,
                columns = GridCells.Adaptive(minSize = 108.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
                contentPadding = PaddingValues(bottom = 96.dp),
                modifier = Modifier
                    .fillMaxSize()
                    .dragToSelect(state, cells, cellOfKey),
            ) {
                items(g, key = { it.handle }) { item -> Thumb(item, item.handle in selected, snap.version) }
            }
        }
    }

    private fun pickable(item: Item) = item.loaded && !item.saved && !item.queued

    /**
     * Google Photos-style selection: long-press a cell, then drag. Every cell between the
     * first and the one under the finger is added (or removed, if the first one was
     * already selected); dragging back undoes it. Near the top or bottom edge the grid
     * scrolls by itself.
     */
    @Composable
    private fun Modifier.dragToSelect(state: LazyGridState, cells: List<List<Int>>, cellOfKey: Map<Any, Int>): Modifier {
        val haptics = LocalHapticFeedback.current
        val drag = remember { DragSelection() }
        var autoScroll by remember { mutableFloatStateOf(0f) }
        val edge = with(LocalDensity.current) { 64.dp.toPx() }
        val speed = with(LocalDensity.current) { 14.dp.toPx() }
        fun cellAt(p: Offset): Int? = state.layoutInfo.visibleItemsInfo.firstOrNull { info ->
            p.x >= info.offset.x && p.x < info.offset.x + info.size.width &&
                p.y >= info.offset.y && p.y < info.offset.y + info.size.height
        }?.let { cellOfKey[it.key] }
        fun extendTo(p: Offset) {
            val cur = cellAt(p) ?: return
            if (drag.start < 0 || cur == drag.current) return
            drag.current = cur
            val range = if (cur >= drag.start) drag.start..cur else cur..drag.start
            val swept = range.flatMap { cells.getOrElse(it) { emptyList() } }.toSet()
            selected = if (drag.adding) drag.base + swept else drag.base - swept
        }
        LaunchedEffect(autoScroll) {
            if (autoScroll == 0f) return@LaunchedEffect
            while (isActive) {
                state.scrollBy(autoScroll)
                drag.last?.let { extendTo(it) }
                delay(16)
            }
        }
        return this.pointerInput(cells, cellOfKey) {
            detectDragGesturesAfterLongPress(
                onDragStart = { p ->
                    val i = cellAt(p) ?: return@detectDragGesturesAfterLongPress
                    val first = cells.getOrElse(i) { emptyList() }
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    drag.start = i
                    drag.current = -1
                    drag.base = selected
                    drag.adding = first.isEmpty() || !first.all { it in selected }
                    drag.last = p
                    extendTo(p)
                },
                onDrag = { change, _ ->
                    if (drag.start < 0) return@detectDragGesturesAfterLongPress
                    change.consume()
                    val p = change.position
                    drag.last = p
                    autoScroll = when {
                        p.y > size.height - edge -> speed
                        p.y < edge -> -speed
                        else -> 0f
                    }
                    extendTo(p)
                },
                onDragEnd = {
                    drag.start = -1
                    drag.last = null
                    autoScroll = 0f
                },
                onDragCancel = {
                    drag.start = -1
                    drag.last = null
                    autoScroll = 0f
                },
            )
        }
    }

    /** Splits the list into runs of the same group number. */
    private fun groupsOf(items: List<Item>): List<List<Item>> {
        val out = ArrayList<List<Item>>()
        var cur = ArrayList<Item>()
        for (item in items) {
            if (cur.isNotEmpty() && cur.last().group != item.group) {
                out.add(cur)
                cur = ArrayList()
            }
            cur.add(item)
        }
        if (cur.isNotEmpty()) out.add(cur)
        return out
    }

    /** "20261225T101010" -> "12/25 10:10:10". */
    private fun shortTime(date: String): String =
        if (date.length >= 15 && date[8] == 'T') {
            "${date.substring(4, 6)}/${date.substring(6, 8)} ${date.substring(9, 11)}:${date.substring(11, 13)}:${date.substring(13, 15)}"
        } else {
            ""
        }

    /** "DSC01234-Edit.JPG" -> "DSC01234": the RAW and JPEG of one shot share it. */
    private fun stem(name: String) = name.takeWhile { it.isLetterOrDigit() }.uppercase()

    /** The selection, plus the other half of each RAW+JPEG pair when asked. */
    private fun deletePlan(items: List<Item>, pairs: Boolean): List<Item> {
        val chosen = items.filter { it.handle in selected }
        if (!pairs) return chosen
        val keys = chosen.map { stem(it.filename) to it.captureDate.take(15) }.toSet()
        return items.filter { it.loaded && (it.handle in selected || (stem(it.filename) to it.captureDate.take(15)) in keys) }
    }

    @Composable
    private fun DeleteDialog(snap: Snapshot) {
        val plan = deletePlan(snap.items, deletePairs)
        val notSaved = plan.count { !it.saved }
        val extra = plan.size - selected.size
        AlertDialog(
            onDismissRequest = { showDelete = false },
            confirmButton = {
                TextButton(
                    enabled = plan.isNotEmpty() && snap.canDelete,
                    onClick = {
                        service?.delete(plan.map { it.handle })
                        selected = emptySet()
                        showDelete = false
                    },
                ) { Text("刪除 ${plan.size} 個檔案", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { showDelete = false }) { Text("取消") } },
            title = { Text("從相機刪除 ${plan.size} 個檔案？") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("會直接刪掉相機記憶卡上的檔案，無法復原。")
                    if (notSaved > 0) {
                        Text("其中 $notSaved 個還沒下載到手機。", color = MaterialTheme.colorScheme.error)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            "同名的 RAW 和 JPEG 一起刪" + if (deletePairs && extra > 0) "（多 $extra 個）" else "",
                            modifier = Modifier.weight(1f),
                        )
                        Switch(checked = deletePairs, onCheckedChange = { deletePairs = it })
                    }
                    Text(
                        plan.take(6).joinToString("、") { it.filename } + if (plan.size > 6) " 等 ${plan.size} 個" else "",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
        )
    }

    /** Copies the picked photos into this app's storage, then starts printing them. */
    private fun printPicked(uris: List<Uri>) {
        copier.execute {
            val dir = File(cacheDir, "print").apply { mkdirs() }
            val files = uris.mapIndexedNotNull { i, uri ->
                runCatching {
                    val name = displayName(uri) ?: "photo-$i.jpg"
                    val out = File(dir, "${System.currentTimeMillis()}-$i-${name.replace(Regex("[^A-Za-z0-9._-]"), "_")}")
                    contentResolver.openInputStream(uri)!!.use { input -> out.outputStream().use { input.copyTo(it) } }
                    PrintJob(out.absolutePath, name)
                }.getOrNull()
            }
            // Show the preview first; printing starts from there.
            runOnUiThread { if (files.isNotEmpty()) previewJobs = files }
        }
    }

    private fun startPrinting(jobs: List<PrintJob>) {
        startForegroundService(Intent(this, TransferService::class.java))
        service?.print(jobs, paper, printerSsid.trim(), printerPassword)
    }

    /** Drops the copies of photos that were picked but not printed. */
    private fun discardPreview() {
        val jobs = previewJobs
        previewJobs = emptyList()
        copier.execute { jobs.forEach { File(it.path).delete() } }
    }

    /**
     * Shows each picked photo exactly as it will print on the chosen paper. The whole
     * photo on white is the default; "fill" crops to the paper, and dragging the
     * preview moves the crop.
     */
    @Composable
    private fun PrintPreview() {
        var index by remember { mutableStateOf(0) }
        val jobs = previewJobs
        val i = index.coerceIn(0, jobs.lastIndex)
        val job = jobs[i]
        val (pw, ph) = if (paper == "square") 848 to 826 else 644 to 826
        var bitmap by remember { mutableStateOf<android.graphics.Bitmap?>(null) }
        var failed by remember { mutableStateOf(false) }
        LaunchedEffect(job, paper) {
            delay(40) // let a drag settle
            val bytes = withContext(Dispatchers.Default) {
                Native.printPreview(job.path, paper, job.layoutJson().toString())
            }
            failed = bytes == null
            bitmap = bytes?.let { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) }
        }
        fun update(j: PrintJob) {
            previewJobs = previewJobs.toMutableList().also { it[i] = j }
        }
        Dialog(
            onDismissRequest = { discardPreview() },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
                Column(
                    modifier = Modifier
                        .windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    // Material 3 full-screen dialog: close on the left, the action on the right,
                    // at the top where it cannot be pushed off screen or under the system bars.
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        TextButton(onClick = { discardPreview() }) { Text("取消") }
                        Text(
                            if (jobs.size > 1) "列印預覽 ${i + 1}/${jobs.size}" else "列印預覽",
                            style = MaterialTheme.typography.titleLarge,
                            maxLines = 1,
                            modifier = Modifier.weight(1f),
                        )
                        Button(onClick = {
                            val toPrint = previewJobs
                            previewJobs = emptyList()
                            startPrinting(toPrint)
                        }) { Text("列印 ${jobs.size} 張", maxLines = 1) }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf("card" to "卡片", "square" to "方形")) {
                            FilterChip(
                                selected = paper == value,
                                onClick = { paper = value; prefs.paper = value },
                                label = { Text(label) },
                            )
                        }
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxWidth(),
                    ) {
                        Box(
                            modifier = Modifier
                                .aspectRatio(pw.toFloat() / ph)
                                .border(1.dp, MaterialTheme.colorScheme.outline)
                                .background(Color.White)
                                .pointerInput(job.fill, i) {
                                    if (!job.fill) return@pointerInput
                                    detectDragGestures { change, amount ->
                                        change.consume()
                                        val cur = previewJobs.getOrNull(i) ?: return@detectDragGestures
                                        update(
                                            cur.copy(
                                                focusX = (cur.focusX - amount.x / size.width).coerceIn(0f, 1f),
                                                focusY = (cur.focusY - amount.y / size.height).coerceIn(0f, 1f),
                                            ),
                                        )
                                    }
                                },
                        ) {
                            bitmap?.let {
                                Image(
                                    bitmap = it.asImageBitmap(),
                                    contentDescription = job.name,
                                    contentScale = ContentScale.Fit,
                                    modifier = Modifier.fillMaxSize(),
                                )
                            }
                            if (failed) {
                                Text("讀不了這張照片", modifier = Modifier.align(Alignment.Center))
                            }
                        }
                    }
                    Text(job.name, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilterChip(selected = !job.fill, onClick = { update(job.copy(fill = false)) }, label = { Text("完整照片") })
                        FilterChip(selected = job.fill, onClick = { update(job.copy(fill = true)) }, label = { Text("填滿裁切") })
                        if (jobs.size > 1) {
                            TextButton(onClick = {
                                previewJobs = previewJobs.map { it.copy(fill = job.fill, focusX = 0.5f, focusY = 0.5f) }
                            }) { Text("套用到全部") }
                        }
                    }
                    Text(
                        if (job.fill) "拖動預覽可以移動裁切位置。無邊框列印，四邊會再被切掉一點點。"
                        else "照片保持原本比例，空白處印成白色。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (jobs.size > 1) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            TextButton(enabled = i > 0, onClick = { index = i - 1 }) { Text("上一張") }
                            TextButton(enabled = i < jobs.lastIndex, onClick = { index = i + 1 }) { Text("下一張") }
                        }
                    }
                }
            }
        }
    }

    private fun displayName(uri: Uri): String? =
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        }

    @Composable
    private fun PrintDialog() {
        AlertDialog(
            onDismissRequest = { showPrint = false },
            confirmButton = {
                TextButton(
                    enabled = printerSsid.isNotBlank() && !snapshot.busy,
                    onClick = {
                        prefs.printerSsid = printerSsid.trim()
                        prefs.printerPassword = printerPassword
                        prefs.paper = paper
                        showPrint = false
                        pickPhotos.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                    },
                ) { Text("選照片預覽") }
            },
            dismissButton = { TextButton(onClick = { showPrint = false }) { Text("取消") } },
            title = { Text("用 SELPHY QX20 列印") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        "印表機開機後會開自己的 Wi-Fi（QX20-xxxx），密碼在墨盒蓋內側的標籤上。列印時手機會離開相機的 Wi-Fi。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = printerSsid,
                        onValueChange = { printerSsid = it },
                        label = { Text("印表機 Wi-Fi 名稱") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = printerPassword,
                        onValueChange = { printerPassword = it },
                        label = { Text("密碼") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Text("相紙")
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf("card" to "卡片 54×85", "square" to "方形 72×85")) {
                            FilterChip(selected = paper == value, onClick = { paper = value }, label = { Text(label) })
                        }
                    }
                    if (snapshot.busy) {
                        Text("照片還在下載，下載完再列印。", style = MaterialTheme.typography.bodySmall)
                    }
                }
            },
        )
    }

    @Composable
    private fun GroupingDialog() {
        var enabled by remember { mutableStateOf(prefs.groupEnabled) }
        var gapMs by remember { mutableStateOf(prefs.groupGapMs) }
        var strictness by remember { mutableStateOf(prefs.groupStrictness) }
        AlertDialog(
            onDismissRequest = { showGrouping = false },
            confirmButton = {
                TextButton(onClick = {
                    prefs.groupEnabled = enabled
                    prefs.groupGapMs = gapMs
                    prefs.groupStrictness = strictness
                    service?.applyGrouping()
                    showGrouping = false
                }) { Text("套用") }
            },
            dismissButton = { TextButton(onClick = { showGrouping = false }) { Text("取消") } },
            title = { Text("照片分組") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text("把連拍和相似的照片分組", modifier = Modifier.weight(1f))
                        Switch(checked = enabled, onCheckedChange = { enabled = it })
                    }
                    Text("連拍間隔：%.1f 秒內算同一組".format(gapMs / 1000.0))
                    Slider(
                        value = gapMs / 1000f,
                        onValueChange = { gapMs = (Math.round(it * 2) * 500).toLong() },
                        valueRange = 0.5f..10f,
                        steps = 18,
                        enabled = enabled,
                    )
                    Text("換景判斷（縮圖要多像才算同一個畫面）")
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf("loose" to "寬鬆", "normal" to "標準", "strict" to "嚴格")) {
                            FilterChip(
                                selected = strictness == value,
                                onClick = { strictness = value },
                                label = { Text(label) },
                                enabled = enabled,
                            )
                        }
                    }
                    Text(
                        "寬鬆：同一隻鳥稍微換姿勢也算同一組。嚴格：畫面一變就分開。",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
        )
    }

    @Composable
    private fun Thumb(
        item: Item,
        isSelected: Boolean,
        version: Int,
        more: Int = 0,
        onClick: (() -> Unit)? = null,
    ) {
        val bmp = remember(item.handle, item.thumb, version) { service?.thumbBitmap(item) }
        val saved = item.saved
        val shape = RoundedCornerShape(12.dp)
        val outline = if (isSelected) MaterialTheme.colorScheme.primary else Color.Transparent
        Box(
            modifier = Modifier
                .aspectRatio(1f)
                .clip(shape)
                .background(MaterialTheme.colorScheme.surfaceVariant)
                .border(3.dp, outline, shape)
                .clickable(enabled = onClick != null || (item.loaded && !item.queued)) {
                    if (onClick != null) onClick() else toggle(item.handle)
                },
        ) {
            if (bmp != null) {
                Image(
                    bitmap = bmp.asImageBitmap(),
                    contentDescription = item.filename,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            }
            if (item.deleteRefused) {
                Surface(
                    color = MaterialTheme.colorScheme.errorContainer,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(top = 32.dp, end = 6.dp),
                ) {
                    Text(
                        "無法刪除",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            if (item.queued) {
                Surface(
                    color = MaterialTheme.colorScheme.secondaryContainer,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(6.dp),
                ) {
                    Text(
                        "排隊中",
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            } else if (item.edited) {
                Surface(
                    color = MaterialTheme.colorScheme.primaryContainer,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(6.dp),
                ) {
                    Text(
                        "已修圖",
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            } else if (saved) {
                Surface(
                    color = MaterialTheme.colorScheme.tertiaryContainer,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(6.dp),
                ) {
                    Text(
                        "已存",
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            if (more > 0) {
                Surface(
                    color = MaterialTheme.colorScheme.inverseSurface.copy(alpha = 0.85f),
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.BottomEnd)
                        .padding(6.dp),
                ) {
                    Text(
                        "+$more",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.inverseOnSurface,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            if (isSelected) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(6.dp)
                        .size(22.dp)
                        .clip(CircleShape)
                        .background(MaterialTheme.colorScheme.primary),
                    contentAlignment = Alignment.Center,
                ) {
                    Text("✓", color = MaterialTheme.colorScheme.onPrimary, style = MaterialTheme.typography.labelMedium)
                }
            }
        }
    }
}

/** Material 3 with the wallpaper-based dynamic colours that Pixel phones use (Android 12+). */
@Composable
fun ZvTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    val scheme = when {
        Build.VERSION.SDK_INT >= 31 && dark -> dynamicDarkColorScheme(context)
        Build.VERSION.SDK_INT >= 31 -> dynamicLightColorScheme(context)
        dark -> darkColorScheme()
        else -> lightColorScheme()
    }
    MaterialTheme(colorScheme = scheme, content = content)
}

/** The drag in progress: where it started, the selection before it, and whether it adds. */
private class DragSelection {
    var start = -1
    var current = -1
    var base: Set<Int> = emptySet()
    var adding = true
    var last: Offset? = null
}
