// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.Manifest
import android.graphics.Color as AndroidColor
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import photos.albumen.backup.BackupSchedule
import photos.albumen.backup.BackupStatusStore
import photos.albumen.backup.CameraRoll
import photos.albumen.backup.CameraRollBackupWorker
import photos.albumen.backup.HostSession

/**
 * Library grid and camera-roll backup. The library address is the only host
 * this activity calls. Backup uses the same worker as the host activity.
 * A copy counts when the receiver SHA-256 matches. The camera-roll item stays.
 */
class MainActivity : ComponentActivity() {
    private val settings by lazy { PreferenceLibrarySettings(this) }
    private val client = LibraryClient(HttpLibraryTransport())

    private var endpoint: String = ""
    private var user: String = ""
    private var password: String = ""
    private var memberId: String = ""

    private var backupMessage by mutableStateOf(BackupLaunch.INTRO)
    private var allowAll by mutableStateOf(false)
    private var backupStatus by mutableStateOf("")

    private val requestPermissions =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { grants ->
            val decision = HostSession.onPermissionResult(
                sdkInt = Build.VERSION.SDK_INT,
                grants = grants,
                endpoint = endpoint,
                user = user,
                password = password,
            ) { endpoint, user, password ->
                CameraRollBackupWorker.enqueue(
                    this,
                    endpoint,
                    user,
                    password,
                    memberId = memberId,
                )
            }
            password = ""
            backupMessage = if (decision.enqueue) {
                decision.message + "\n\n" + BackupSchedule.FIRST_RUN_MESSAGE
            } else {
                decision.message
            }
            allowAll = decision.allowAll
            if (Build.VERSION.SDK_INT >= 33) {
                requestNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
            backupStatus = BackupStatusStore.read(this)
        }

    private val requestNotifications =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (!granted) {
                backupMessage = backupMessage + "\n\n" + BackupLaunch.NOTIFICATION_DENIED
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = AndroidColor.BLACK
        window.navigationBarColor = AndroidColor.BLACK
        backupStatus = BackupStatusStore.read(this)
        setContent {
            AlbumenTheme {
                AlbumenRoot(
                    settings = settings,
                    client = client,
                    backupMessage = backupMessage,
                    backupStatus = backupStatus,
                    allowAll = allowAll,
                    onSaveBackup = { endpoint, user, password ->
                        this.endpoint = endpoint.trim()
                        this.user = user.trim()
                        this.password = password
                        this.memberId = ""
                        requestAccess()
                    },
                    onPair = { uri, fingerprint ->
                        when (val result = BackupLaunch.pair(uri, fingerprint)) {
                            is PairResult.Refused -> backupMessage = result.message
                            is PairResult.Ready -> {
                                val blocked = CameraRoll.permissionBlock(this)
                                if (blocked != null) {
                                    backupMessage = blocked
                                    allowAll = blocked == CameraRoll.SELECTED_ONLY_BLOCK
                                } else {
                                    this.endpoint = result.endpoint
                                    this.user = result.user
                                    this.password = result.password
                                    this.memberId = result.memberId
                                    requestAccess()
                                }
                            }
                        }
                    },
                    onAllowAll = { requestAccess() },
                )
            }
        }
    }

    override fun onResume() {
        super.onResume()
        backupStatus = BackupStatusStore.read(this)
        if (allowAll && CameraRoll.permissionBlock(this) == null) {
            requestAccess()
        }
    }

    /**
     * Ask for access. With full access already granted this returns at once.
     */
    internal fun requestAccess() {
        val permissions = if (CameraRoll.permissionBlock(this) == null) {
            CameraRoll.requiredPermissions()
        } else {
            CameraRoll.requestedPermissions()
        }
        requestPermissions.launch(permissions)
    }
}

private data class LoadRequest(val host: String, val cursor: String?, val append: Boolean, val nonce: Int)

@Composable
private fun AlbumenRoot(
    settings: LibrarySettings,
    client: LibraryClient,
    backupMessage: String,
    backupStatus: String,
    allowAll: Boolean,
    onSaveBackup: (String, String, String) -> Unit,
    onPair: (String, String) -> Unit,
    onAllowAll: () -> Unit,
) {
    var host by remember { mutableStateOf(settings.host()) }
    var editing by remember { mutableStateOf(host.isBlank()) }
    var section by remember { mutableStateOf(AlbumenSection.Library) }
    var events by remember { mutableStateOf<List<LibraryEvent>>(emptyList()) }
    var nextCursor by remember { mutableStateOf<String?>(null) }
    var hasMore by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(false) }
    var libraryMessage by remember { mutableStateOf("") }
    var request by remember { mutableStateOf<LoadRequest?>(null) }
    var openEventId by remember { mutableStateOf<String?>(null) }
    var open by remember { mutableStateOf<LibraryPhoto?>(null) }
    var nonce by remember { mutableStateOf(0) }

    LaunchedEffect(request) {
        val current = request ?: return@LaunchedEffect
        loading = true
        if (!current.append) libraryMessage = "Reading the library…"
        val result = withContext(Dispatchers.IO) { client.fetch(current.host, current.cursor) }
        loading = false
        when (result) {
            is LibraryLoad.Failed -> {
                libraryMessage = result.message
                if (!current.append) {
                    events = emptyList()
                    hasMore = false
                    nextCursor = null
                }
            }
            is LibraryLoad.Ready -> {
                events = if (current.append) events + result.events else result.events
                nextCursor = result.nextCursor
                hasMore = result.nextCursor != null
                libraryMessage = when {
                    events.isEmpty() -> "This library has no pictures yet."
                    else -> "Read only."
                }
            }
        }
    }

    val line = when {
        editing -> ""
        section == AlbumenSection.Backup -> backupMessage.lineSequence().firstOrNull().orEmpty()
        loading && events.isEmpty() -> "Reading the library…"
        else -> libraryMessage
    }

    Box(Modifier.fillMaxSize()) {
        AlbumenChrome(
            section = section,
            onSection = {
                section = it
                editing = false
                openEventId = null
                open = null
            },
            onAddress = { editing = true },
            message = line,
        ) {
            when {
                editing -> AddressForm(
                    initial = host,
                    onSave = { raw ->
                        when (val decision = rememberHost(settings, raw)) {
                            is HostDecision.Refused -> libraryMessage = decision.message
                            is HostDecision.Saved -> {
                                host = decision.origin
                                editing = false
                                section = AlbumenSection.Library
                                events = emptyList()
                                openEventId = null
                                open = null
                                nextCursor = null
                                hasMore = false
                                nonce += 1
                                request = LoadRequest(decision.origin, null, append = false, nonce = nonce)
                            }
                        }
                    },
                    onLibrary = if (host.isBlank()) null else ({ editing = false }),
                )
                section == AlbumenSection.Backup -> BackupForm(
                    allowAll = allowAll,
                    status = listOf(backupMessage, backupStatus).filter { it.isNotBlank() }.joinToString("\n\n"),
                    onAllowAll = onAllowAll,
                    onSave = onSaveBackup,
                    onPair = onPair,
                )
                else -> {
                    val chosen = events.firstOrNull { it.id == openEventId }
                    if (chosen == null) {
                        EventCoverGrid(
                            events = events,
                            imageFor = { photo -> loadedThumb(host, photo, client) },
                            onOpen = { openEventId = it.id },
                            hasMore = hasMore,
                            loading = loading,
                            onNearEnd = {
                                val cursor = nextCursor
                                if (!loading && cursor != null) {
                                    nonce += 1
                                    request = LoadRequest(host, cursor, append = true, nonce = nonce)
                                }
                            },
                        )
                    } else {
                        EventPictures(
                            event = chosen,
                            imageFor = { photo -> loadedThumb(host, photo, client) },
                            onOpen = { open = it },
                            onBack = { openEventId = null },
                        )
                    }
                }
            }
        }
        val photo = open
        if (photo != null && !editing && section == AlbumenSection.Library) {
            Viewer(image = loadedViewer(host, photo, client), onClose = { open = null })
        }
    }

    LaunchedEffect(host) {
        if (host.isNotBlank() && request == null) {
            request = LoadRequest(host, null, append = false, nonce = 0)
        }
    }
}

@Composable
private fun loadedThumb(origin: String, photo: LibraryPhoto, client: LibraryClient): ImageBitmap? {
    var image by remember(origin, photo.path) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(origin, photo.path) {
        val bytes = withContext(Dispatchers.IO) {
            when (val result = client.preview(origin, photo.path)) {
                is PreviewLoad.Bytes -> result.bytes
                is PreviewLoad.Failed -> null
            }
        } ?: return@LaunchedEffect
        val decoded = decodePreview(bytes, 256) ?: return@LaunchedEffect
        image = decoded.asImageBitmap()
    }
    return image
}

@Composable
private fun loadedViewer(origin: String, photo: LibraryPhoto, client: LibraryClient): ImageBitmap? {
    var image by remember(origin, photo.path) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(origin, photo.path) {
        val bytes = withContext(Dispatchers.IO) {
            when (val result = client.preview(origin, photo.path)) {
                is PreviewLoad.Bytes -> result.bytes
                is PreviewLoad.Failed -> null
            }
        } ?: return@LaunchedEffect
        val decoded = decodePreview(bytes, 2048) ?: return@LaunchedEffect
        image = decoded.asImageBitmap()
    }
    return image
}
