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
import androidx.activity.enableEdgeToEdge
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
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/** What the screen shows; replaced as a whole whenever the service reports a change. */
data class Snapshot(
    val status: String = "尚未連線",
    val progress: String = "",
    val connected: Boolean = false,
    val busy: Boolean = false,
    val items: List<Item> = emptyList(),
    val version: Int = 0,
)

class MainActivity : ComponentActivity(), TransferService.Listener {
    private var service: TransferService? = null
    private lateinit var prefs: Prefs

    private var snapshot by mutableStateOf(Snapshot())
    private var selected by mutableStateOf(setOf<Int>())
    private var showLog by mutableStateOf(false)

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
        setContent { ZvTheme { Screen() } }
        requestNeededPermissions()
        bindService(Intent(this, TransferService::class.java), connection, Context.BIND_AUTO_CREATE)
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
        )
        // Drop selections of files that are now saved or already queued.
        val done = v.items.filter { it.saved || it.queued }.map { it.handle }.toSet()
        if (selected.any { it in done }) selected = selected - done
    }

    private fun requestNeededPermissions() {
        val wanted = if (Build.VERSION.SDK_INT >= 33) {
            arrayOf(Manifest.permission.POST_NOTIFICATIONS, Manifest.permission.NEARBY_WIFI_DEVICES)
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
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
        selected = selected + v.items.filter { !it.saved && !it.queued }.map { it.handle }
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
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilledTonalButton(onClick = { selectUnsaved() }) { Text("選未下載") }
                        OutlinedButton(onClick = { selected = emptySet() }) { Text("清除選取") }
                        TextButton(onClick = { service?.refresh() }) { Text("重新整理") }
                    }
                }
                Grid(snap)
            }
        }
        if (showLog) {
            val text = remember(showLog) { service?.logText().orEmpty().ifEmpty { "（沒有記錄）" } }
            AlertDialog(
                onDismissRequest = { showLog = false },
                confirmButton = { TextButton(onClick = { showLog = false }) { Text("關閉") } },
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
            }
        }
    }

    @Composable
    private fun ConnectForm() {
        var ssid by remember { mutableStateOf(prefs.ssid) }
        var pass by remember { mutableStateOf(prefs.password) }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                "相機：MENU → 網路 → 智慧型手機連線 → 連線，把畫面上的 SSID 與密碼填在這裡。",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedTextField(
                value = ssid,
                onValueChange = { ssid = it.trim() },
                label = { Text("SSID（DIRECT-xxxx）") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = pass,
                onValueChange = { pass = it },
                label = { Text("密碼") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = { connect(ssid, pass, false) }, enabled = ssid.isNotEmpty()) {
                    Text("連線相機")
                }
                OutlinedButton(onClick = { connect(ssid, pass, true) }) {
                    Text("用目前的 Wi-Fi")
                }
            }
        }
    }

    @Composable
    private fun Grid(snap: Snapshot) {
        LazyVerticalGrid(
            columns = GridCells.Adaptive(minSize = 108.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
            contentPadding = PaddingValues(bottom = 96.dp),
            modifier = Modifier.fillMaxSize(),
        ) {
            items(snap.items, key = { it.handle }) { item ->
                Thumb(item, item.handle in selected, snap.version)
            }
        }
    }

    @Composable
    private fun Thumb(item: Item, isSelected: Boolean, version: Int) {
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
                .clickable(enabled = !item.queued) { toggle(item.handle) },
        ) {
            if (bmp != null) {
                Image(
                    bitmap = bmp.asImageBitmap(),
                    contentDescription = item.filename,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            }
            Surface(
                color = MaterialTheme.colorScheme.surface.copy(alpha = 0.82f),
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .fillMaxWidth(),
            ) {
                Text(
                    item.filename,
                    style = MaterialTheme.typography.labelSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 3.dp),
                )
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
