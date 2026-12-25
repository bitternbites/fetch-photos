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
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.res.stringResource
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale

/** What the screen shows; replaced as a whole whenever the service reports a change. */
data class Snapshot(
    val status: Words = Words("not_connected"),
    val progress: Words = Words(),
    val connected: Boolean = false,
    val busy: Boolean = false,
    val items: List<Item> = emptyList(),
    val version: Int = 0,
    val printStatus: Words = Words(),
    val printBusy: Boolean = false,
    val canDelete: Boolean = false,
    val preview: PreviewState? = null,
)

/** The photos the large view pages through, opened on `start`. */
data class Viewer(val handles: List<Int>, val start: Int)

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
    private var viewer by mutableStateOf<Viewer?>(null)
    private var showHiddenList by mutableStateOf(false)
    private var showHidden by mutableStateOf(false)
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
            preview = v.preview,
        )
        // Drop selections of files that are now queued or gone from the camera.
        val present = v.items.filter(::pickable).map { it.handle }.toSet()
        if (selected.any { it !in present }) selected = selected intersect present
    }

    /** Puts the whole log on the clipboard, so it can be pasted into a message. */
    private fun copyLog(text: String) {
        getSystemService(android.content.ClipboardManager::class.java)
            .setPrimaryClip(android.content.ClipData.newPlainText(getString(R.string.log_clip_label), text))
        // Android 13 and later show their own confirmation.
        if (Build.VERSION.SDK_INT < 33) {
            android.widget.Toast.makeText(this, getString(R.string.log_copied), android.widget.Toast.LENGTH_SHORT).show()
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
                    scanMessage = getString(R.string.scan_not_camera)
                    return@addOnSuccessListener
                }
                val o = JSONObject(json)
                ssidInput = o.getString("ssid")
                passInput = o.getString("password")
                scanMessage = getString(R.string.scan_read, o.optString("model", getString(R.string.camera)))
                connect(ssidInput, passInput, false)
            }
            .addOnFailureListener { e -> scanMessage = getString(R.string.scan_failed, e.message ?: e.toString()) }
    }

    private fun startDownload() {
        val s = service ?: return
        if (selected.isEmpty()) return
        startForegroundService(Intent(this, TransferService::class.java))
        s.download(selectedNew())
        selected = emptySet()
    }

    private fun toggle(item: Item) {
        if (!pickable(item)) return
        selected = if (item.handle in selected) selected - item.handle else selected + item.handle
    }

    /** The selected photos not in the gallery yet, the ones a download fetches. */
    private fun selectedNew(): List<Int> {
        val byHandle = snapshot.items.associateBy { it.handle }
        return selected.filter { byHandle[it]?.saved == false }
    }

    private fun selectUnsaved() {
        val v = service?.view ?: return
        selected = selected + v.items.filter { pickable(it) && !it.saved && !it.hidden }.map { it.handle }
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
                        TextButton(onClick = { showPrint = true }) { Text(stringResource(R.string.action_print)) }
                        TextButton(onClick = { showGrouping = true }) { Text(stringResource(R.string.action_grouping)) }
                        TextButton(onClick = { showLog = true }) { Text(stringResource(R.string.action_log)) }
                        TextButton(onClick = { openBatterySettings() }) { Text(stringResource(R.string.action_battery)) }
                    },
                )
            },
            floatingActionButton = {
                val fresh = selectedNew().size
                if (fresh > 0 && !snap.busy) {
                    ExtendedFloatingActionButton(onClick = { startDownload() }) {
                        Text(stringResource(R.string.download_n, fresh))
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
                        val hiddenCount = snap.items.count { it.hidden }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilledTonalButton(onClick = { selectUnsaved() }) { Text(stringResource(R.string.select_unsaved)) }
                            TextButton(onClick = { service?.refresh() }) { Text(stringResource(R.string.refresh)) }
                            if (hiddenCount > 0) {
                                TextButton(onClick = { showHiddenList = true }) {
                                    Text(stringResource(R.string.hidden_n, hiddenCount))
                                }
                            }
                        }
                        Text(
                            stringResource(R.string.hint_select),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        val byHandle = snap.items.associateBy { it.handle }
                        val allHidden = selected.all { byHandle[it]?.hidden == true }
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(stringResource(R.string.selected_n, selected.size), style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f))
                            OutlinedButton(onClick = { selected = emptySet() }) { Text(stringResource(R.string.clear_selection)) }
                            TextButton(onClick = {
                                service?.hide(selected, !allHidden)
                                selected = emptySet()
                            }) { Text(stringResource(if (allHidden) R.string.unhide else R.string.hide)) }
                            if (snap.canDelete) {
                                TextButton(
                                    enabled = !snap.busy,
                                    onClick = { showDelete = true },
                                ) { Text(stringResource(R.string.delete_from_camera), color = MaterialTheme.colorScheme.error) }
                            }
                        }
                        if (!snap.canDelete) {
                            Text(
                                stringResource(R.string.delete_not_allowed_note),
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
        if (showHiddenList) HiddenDialog(snap)
        viewer?.let { PhotoViewer(it, snap) }
        if (showLog) {
            val none = stringResource(R.string.no_log)
            val text = remember(showLog) { service?.logText().orEmpty().ifEmpty { none } }
            AlertDialog(
                onDismissRequest = { showLog = false },
                confirmButton = { TextButton(onClick = { showLog = false }) { Text(stringResource(R.string.close)) } },
                dismissButton = { TextButton(onClick = { copyLog(text) }) { Text(stringResource(R.string.copy_log)) } },
                title = { Text(stringResource(R.string.log_title)) },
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
                Text(say(snap.status), style = MaterialTheme.typography.titleMedium)
                if (snap.progress.key.isNotEmpty()) {
                    Text(say(snap.progress), style = MaterialTheme.typography.bodyMedium)
                }
                if (snap.busy) {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                    TextButton(onClick = { service?.cancel() }, contentPadding = PaddingValues(0.dp)) {
                        Text(stringResource(R.string.cancel_download))
                    }
                }
                if (snap.connected) {
                    TextButton(onClick = { service?.disconnect() }, contentPadding = PaddingValues(0.dp)) {
                        Text(stringResource(R.string.disconnect))
                    }
                }
                if (snap.printStatus.key.isNotEmpty()) {
                    Text(stringResource(R.string.print_status, say(snap.printStatus)), style = MaterialTheme.typography.bodyMedium)
                }
                if (snap.printBusy) {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                    TextButton(onClick = { service?.cancelPrint() }, contentPadding = PaddingValues(0.dp)) {
                        Text(stringResource(R.string.cancel_print))
                    }
                }
            }
        }
    }

    @Composable
    private fun ConnectForm() {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                stringResource(R.string.connect_hint),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(onClick = { scanCameraQr() }, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.scan_qr))
            }
            if (scanMessage.isNotEmpty()) {
                Text(scanMessage, style = MaterialTheme.typography.bodySmall)
            }
            Text(
                stringResource(R.string.manual_hint),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedTextField(
                value = ssidInput,
                onValueChange = { ssidInput = it.trim() },
                label = { Text(stringResource(R.string.ssid_label)) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = passInput,
                onValueChange = { passInput = it },
                label = { Text(stringResource(R.string.password)) },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { connect(ssidInput, passInput, false) }, enabled = ssidInput.isNotEmpty()) {
                    Text(stringResource(R.string.connect_with_password))
                }
                OutlinedButton(onClick = { connect(ssidInput, passInput, true) }) {
                    Text(stringResource(R.string.use_current_wifi))
                }
            }
        }
    }

    @Composable
    private fun Grid(snap: Snapshot) {
        val shown = remember(snap.items, showHidden) { snap.items.filter { showHidden || !it.hidden } }
        val groups = remember(shown) { groupsOf(shown) }
        // A tap opens the photo large, paging through every photo in the grid.
        val viewable = remember(shown) { shown.filter { it.loaded }.map { it.handle } }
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
                    Thumb(cover, cover.handle in selected, snap.version) {
                        if (selected.isEmpty()) viewer = Viewer(viewable, cover.handle) else toggle(cover)
                    }
                } else {
                    val handles = g.map { it.handle }
                    Thumb(
                        cover,
                        isSelected = handles.any { it in selected },
                        version = snap.version,
                        more = g.size - 1,
                        // A tap opens the group, and while selecting it adds or
                        // removes the whole group.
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
        val pickable = g.filter(::pickable).map { it.handle }
        val position = remember(snap.items) { snap.items.withIndex().associate { (i, item) -> item.handle to i } }
        val state = rememberLazyGridState()
        ReportVisible(state, position)
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                TextButton(onClick = { openGroup = null }) { Text(stringResource(R.string.back)) }
                Column(modifier = Modifier.weight(1f)) {
                    Text(stringResource(R.string.photo_count, g.size), style = MaterialTheme.typography.titleSmall)
                    if (time.isNotEmpty()) {
                        Text(time, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                if (pickable.isNotEmpty()) {
                    val all = selected.containsAll(pickable)
                    TextButton(onClick = { selected = if (all) selected - pickable.toSet() else selected + pickable }) {
                        Text(stringResource(if (all) R.string.deselect else R.string.select_group))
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
                val viewable = g.filter { it.loaded }.map { it.handle }
                items(g, key = { it.handle }) { item ->
                    Thumb(item, item.handle in selected, snap.version) {
                        if (selected.isEmpty()) viewer = Viewer(viewable, item.handle) else toggle(item)
                    }
                }
            }
        }
    }

    /** Photos that can be selected: downloaded or not, but not while queued. */
    private fun pickable(item: Item) = item.loaded && !item.queued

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

    /** "20261225T101010" as month, day and time in the app's language, or "" if unreadable. */
    private fun shortTime(date: String): String {
        val time = runCatching {
            LocalDateTime.parse(date.take(15), DateTimeFormatter.ofPattern("yyyyMMdd'T'HHmmss"))
        }.getOrNull() ?: return ""
        val locale = resources.configuration.locales[0] ?: Locale.getDefault()
        val pattern = android.text.format.DateFormat.getBestDateTimePattern(locale, "MMMdHHmmss")
        return time.format(DateTimeFormatter.ofPattern(pattern, locale))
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
                ) { Text(stringResource(R.string.delete_n_files, plan.size), color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { showDelete = false }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.delete_title, plan.size)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(stringResource(R.string.delete_warning))
                    if (notSaved > 0) {
                        Text(stringResource(R.string.delete_not_saved, notSaved), color = MaterialTheme.colorScheme.error)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            stringResource(R.string.delete_pairs) +
                                if (deletePairs && extra > 0) stringResource(R.string.delete_pairs_extra, extra) else "",
                            modifier = Modifier.weight(1f),
                        )
                        Switch(checked = deletePairs, onCheckedChange = { deletePairs = it })
                    }
                    Text(
                        plan.take(6).joinToString(stringResource(R.string.list_separator)) { it.filename } +
                            if (plan.size > 6) stringResource(R.string.and_more, plan.size) else "",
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
                        TextButton(onClick = { discardPreview() }) { Text(stringResource(R.string.cancel)) }
                        Text(
                            if (jobs.size > 1) stringResource(R.string.print_preview_n, i + 1, jobs.size) else stringResource(R.string.print_preview),
                            style = MaterialTheme.typography.titleLarge,
                            maxLines = 1,
                            modifier = Modifier.weight(1f),
                        )
                        Button(onClick = {
                            val toPrint = previewJobs
                            previewJobs = emptyList()
                            startPrinting(toPrint)
                        }) { Text(stringResource(R.string.print_n, jobs.size), maxLines = 1) }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf("card" to R.string.paper_card, "square" to R.string.paper_square)) {
                            FilterChip(
                                selected = paper == value,
                                onClick = { paper = value; prefs.paper = value },
                                label = { Text(stringResource(label)) },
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
                                Text(stringResource(R.string.cant_read_photo), modifier = Modifier.align(Alignment.Center))
                            }
                        }
                    }
                    Text(job.name, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilterChip(selected = !job.fill, onClick = { update(job.copy(fill = false)) }, label = { Text(stringResource(R.string.layout_fit)) })
                        FilterChip(selected = job.fill, onClick = { update(job.copy(fill = true)) }, label = { Text(stringResource(R.string.layout_fill)) })
                        if (jobs.size > 1) {
                            TextButton(onClick = {
                                previewJobs = previewJobs.map { it.copy(fill = job.fill, focusX = 0.5f, focusY = 0.5f) }
                            }) { Text(stringResource(R.string.apply_all)) }
                        }
                    }
                    Text(
                        stringResource(if (job.fill) R.string.fill_hint else R.string.fit_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (jobs.size > 1) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            TextButton(enabled = i > 0, onClick = { index = i - 1 }) { Text(stringResource(R.string.previous)) }
                            TextButton(enabled = i < jobs.lastIndex, onClick = { index = i + 1 }) { Text(stringResource(R.string.next)) }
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
                ) { Text(stringResource(R.string.pick_to_preview)) }
            },
            dismissButton = { TextButton(onClick = { showPrint = false }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.print_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        stringResource(R.string.print_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = printerSsid,
                        onValueChange = { printerSsid = it },
                        label = { Text(stringResource(R.string.printer_wifi_name)) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = printerPassword,
                        onValueChange = { printerPassword = it },
                        label = { Text(stringResource(R.string.password)) },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Text(stringResource(R.string.paper))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf("card" to R.string.paper_card_size, "square" to R.string.paper_square_size)) {
                            FilterChip(selected = paper == value, onClick = { paper = value }, label = { Text(stringResource(label)) })
                        }
                    }
                    if (snapshot.busy) {
                        Text(stringResource(R.string.print_wait_download), style = MaterialTheme.typography.bodySmall)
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
                }) { Text(stringResource(R.string.apply)) }
            },
            dismissButton = { TextButton(onClick = { showGrouping = false }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.grouping_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.grouping_switch), modifier = Modifier.weight(1f))
                        Switch(checked = enabled, onCheckedChange = { enabled = it })
                    }
                    Text(stringResource(R.string.grouping_gap, "%.1f".format(gapMs / 1000.0)))
                    Slider(
                        value = gapMs / 1000f,
                        onValueChange = { gapMs = (Math.round(it * 2) * 500).toLong() },
                        valueRange = 0.5f..10f,
                        steps = 18,
                        enabled = enabled,
                    )
                    Text(stringResource(R.string.grouping_scene))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for ((value, label) in listOf(
                            "loose" to R.string.strictness_loose,
                            "normal" to R.string.strictness_normal,
                            "strict" to R.string.strictness_strict,
                        )) {
                            FilterChip(
                                selected = strictness == value,
                                onClick = { strictness = value },
                                label = { Text(stringResource(label)) },
                                enabled = enabled,
                            )
                        }
                    }
                    Text(
                        stringResource(R.string.grouping_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
        )
    }

    @Composable
    private fun say(w: Words): String = LocalContext.current.say(w)

    /**
     * The hidden photos still on the camera, as runs of file numbers in camera order,
     * so they are easy to tick in the camera's own delete screen.
     */
    @Composable
    private fun HiddenDialog(snap: Snapshot) {
        val hidden = snap.items.filter { it.loaded && it.hidden }
        val runs = remember(hidden) { hiddenRuns(hidden) }
        AlertDialog(
            onDismissRequest = { showHiddenList = false },
            confirmButton = { TextButton(onClick = { showHiddenList = false }) { Text(stringResource(R.string.close)) } },
            dismissButton = {
                if (hidden.isNotEmpty()) {
                    TextButton(onClick = {
                        service?.hide(hidden.map { it.handle }, false)
                        showHiddenList = false
                    }) { Text(stringResource(R.string.unhide)) }
                }
            },
            title = { Text(stringResource(R.string.hidden_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        stringResource(R.string.hidden_hint),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (runs.isEmpty()) Text(stringResource(R.string.hidden_empty))
                    Column(
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .heightIn(max = 280.dp)
                            .verticalScroll(rememberScrollState()),
                    ) {
                        for (run in runs) {
                            val name = if (run.first == run.last) run.first else stringResource(R.string.range, run.first, run.last)
                            Text(stringResource(R.string.range_count, name, run.count), style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.hidden_show_in_grid), modifier = Modifier.weight(1f))
                        Switch(checked = showHidden, onCheckedChange = { showHidden = it })
                    }
                }
            },
        )
    }

    /** One run of hidden shots with consecutive file numbers, such as DSC01234 to DSC01240. */
    private data class HiddenRun(val first: String, val last: String, val count: Int)

    private fun hiddenRuns(items: List<Item>): List<HiddenRun> {
        // The RAW and JPEG of a shot share a stem and are one image on the camera.
        val stems = items.map { stem(it.filename) }.distinct()
        val numbered = Regex("^(\\D*)(\\d+)$")
        val (withNumbers, others) = stems.partition { numbered.matches(it) }
        val runs = ArrayList<HiddenRun>()
        withNumbers
            .map { numbered.find(it)!!.groupValues }
            .sortedWith(compareBy({ it[1] }, { it[2].toLong() }))
            .forEach { g ->
                val prev = runs.lastOrNull()
                val n = g[2].toLong()
                val prevMatch = prev?.let { numbered.find(it.last)!!.groupValues }
                if (prevMatch != null && prevMatch[1] == g[1] && prevMatch[2].toLong() + 1 == n) {
                    runs[runs.lastIndex] = prev.copy(last = g[0], count = prev.count + 1)
                } else {
                    runs.add(HiddenRun(g[0], g[0], 1))
                }
            }
        return runs + others.sorted().map { HiddenRun(it, it, 1) }
    }

    /**
     * Shows photos one at a time, as large as the screen allows. The full JPEG comes from
     * the camera while the thumbnail stands in; swipe for the next one, pinch or
     * double-tap to zoom.
     */
    @Composable
    private fun PhotoViewer(v: Viewer, snap: Snapshot) {
        val byHandle = remember(snap.items) { snap.items.associateBy { it.handle } }
        val pager = rememberPagerState(initialPage = v.handles.indexOf(v.start).coerceAtLeast(0)) { v.handles.size }
        var zoomed by remember { mutableStateOf(false) }
        val current = v.handles.getOrNull(pager.currentPage)
        LaunchedEffect(current) { service?.preview(current) }
        DisposableEffect(Unit) { onDispose { service?.preview(null) } }
        Dialog(
            onDismissRequest = { viewer = null },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black),
            ) {
                HorizontalPager(
                    state = pager,
                    userScrollEnabled = !zoomed,
                    key = { v.handles[it] },
                    modifier = Modifier.fillMaxSize(),
                ) { page ->
                    val item = byHandle[v.handles[page]]
                    if (item != null) {
                        ViewerPage(item, snap.preview, page == pager.currentPage) { zoomed = it }
                    }
                }
                val item = current?.let { byHandle[it] } ?: return@Box
                val bar = Color.Black.copy(alpha = 0.55f)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .align(Alignment.TopCenter)
                        .fillMaxWidth()
                        .background(bar)
                        .windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                ) {
                    TextButton(onClick = { viewer = null }) { Text(stringResource(R.string.close), color = Color.White) }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(item.filename, color = Color.White, style = MaterialTheme.typography.titleSmall, maxLines = 1)
                        Text(
                            "${shortTime(item.captureDate)}  ${pager.currentPage + 1}/${v.handles.size}",
                            color = Color.White.copy(alpha = 0.75f),
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
                val p = snap.preview?.takeIf { it.handle == item.handle }
                val note = when {
                    p == null -> ""
                    p.error.key.isNotEmpty() -> say(p.error)
                    p.path == null -> stringResource(R.string.viewer_loading, p.percent)
                    else -> ""
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .background(bar)
                        .windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text(note, color = Color.White, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                    TextButton(onClick = { service?.hide(listOf(item.handle), !item.hidden) }) {
                        Text(stringResource(if (item.hidden) R.string.unhide else R.string.hide), color = Color.White)
                    }
                    when {
                        item.queued -> Text(stringResource(R.string.badge_queued), color = Color.White)
                        item.saved -> Text(stringResource(R.string.badge_saved), color = Color.White)
                        else -> FilledTonalButton(onClick = {
                            startForegroundService(Intent(this@MainActivity, TransferService::class.java))
                            service?.download(listOf(item.handle))
                        }) { Text(stringResource(R.string.download)) }
                    }
                }
            }
        }
    }

    @Composable
    private fun ViewerPage(item: Item, preview: PreviewState?, current: Boolean, onZoom: (Boolean) -> Unit) {
        val thumb = remember(item.handle, item.thumb) { service?.thumbBitmap(item) }
        val path = preview?.takeIf { it.handle == item.handle }?.path
        var full by remember(item.handle) { mutableStateOf<android.graphics.Bitmap?>(null) }
        LaunchedEffect(path) {
            if (path != null) full = withContext(Dispatchers.IO) { decodeForScreen(path) }
        }
        var scale by remember(item.handle) { mutableFloatStateOf(1f) }
        var offset by remember(item.handle) { mutableStateOf(Offset.Zero) }
        LaunchedEffect(current) {
            if (!current) {
                scale = 1f
                offset = Offset.Zero
            }
        }
        LaunchedEffect(scale, current) { if (current) onZoom(scale > 1f) }
        val bmp = full ?: thumb ?: return
        Image(
            bitmap = bmp.asImageBitmap(),
            contentDescription = item.filename,
            contentScale = ContentScale.Fit,
            modifier = Modifier
                .fillMaxSize()
                .pointerInput(item.handle) {
                    detectTapGestures(onDoubleTap = {
                        scale = if (scale > 1f) 1f else 2.5f
                        offset = Offset.Zero
                    })
                }
                .pointerInput(item.handle) {
                    // Two fingers zoom; once zoomed, one finger pans. Otherwise the
                    // pager gets the swipe.
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false)
                        do {
                            val event = awaitPointerEvent()
                            if (event.changes.size > 1 || scale > 1f) {
                                scale = (scale * event.calculateZoom()).coerceIn(1f, 5f)
                                val pan = event.calculatePan()
                                val maxX = size.width * (scale - 1) / 2
                                val maxY = size.height * (scale - 1) / 2
                                offset = if (scale == 1f) {
                                    Offset.Zero
                                } else {
                                    Offset(
                                        (offset.x + pan.x).coerceIn(-maxX, maxX),
                                        (offset.y + pan.y).coerceIn(-maxY, maxY),
                                    )
                                }
                                event.changes.forEach { if (it.positionChanged()) it.consume() }
                            }
                        } while (event.changes.any { it.pressed })
                    }
                }
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                    translationX = offset.x
                    translationY = offset.y
                },
        )
    }

    /** Decodes a camera JPEG small enough to draw, turned the way the camera was held. */
    private fun decodeForScreen(path: String): android.graphics.Bitmap? {
        val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
        android.graphics.BitmapFactory.decodeFile(path, bounds)
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / sample > LARGEST_SIDE) sample *= 2
        val bmp = android.graphics.BitmapFactory.decodeFile(
            path,
            android.graphics.BitmapFactory.Options().apply { inSampleSize = sample },
        ) ?: return null
        val degrees = when (
            runCatching {
                android.media.ExifInterface(path).getAttributeInt(android.media.ExifInterface.TAG_ORIENTATION, 1)
            }.getOrDefault(1)
        ) {
            android.media.ExifInterface.ORIENTATION_ROTATE_90 -> 90f
            android.media.ExifInterface.ORIENTATION_ROTATE_180 -> 180f
            android.media.ExifInterface.ORIENTATION_ROTATE_270 -> 270f
            else -> return bmp
        }
        val m = android.graphics.Matrix().apply { postRotate(degrees) }
        return android.graphics.Bitmap.createBitmap(bmp, 0, 0, bmp.width, bmp.height, m, true)
    }

    @Composable
    private fun Thumb(
        item: Item,
        isSelected: Boolean,
        version: Int,
        more: Int = 0,
        onClick: () -> Unit,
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
                .clickable(enabled = item.loaded, onClick = onClick),
        ) {
            if (bmp != null) {
                Image(
                    bitmap = bmp.asImageBitmap(),
                    contentDescription = item.filename,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier
                        .fillMaxSize()
                        .alpha(if (item.hidden) 0.4f else 1f),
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
                        stringResource(R.string.badge_delete_refused),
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
                        stringResource(R.string.badge_queued),
                        style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            } else if (item.hidden) {
                Surface(
                    color = MaterialTheme.colorScheme.surfaceVariant,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(6.dp),
                ) {
                    Text(
                        stringResource(R.string.badge_hidden),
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
                        stringResource(R.string.badge_edited),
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
                        stringResource(R.string.badge_saved),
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

/** The longest side a photo is decoded at for the large view, a size every GPU can draw. */
private const val LARGEST_SIDE = 4096

/** The drag in progress: where it started, the selection before it, and whether it adds. */
private class DragSelection {
    var start = -1
    var current = -1
    var base: Set<Int> = emptySet()
    var adding = true
    var last: Offset? = null
}
