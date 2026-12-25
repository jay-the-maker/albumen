// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host

import android.Manifest
import android.graphics.BitmapFactory
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkRequest
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Favorite
import androidx.compose.material.icons.filled.FavoriteBorder
import androidx.compose.material.icons.filled.Photo
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.media3.common.MediaItem
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.ui.PlayerView
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import photos.albumen.backup.CameraRoll
import photos.albumen.host.lan.ByteCountText
import photos.albumen.host.lan.ConnectionCopy
import photos.albumen.host.lan.DeviceBoard
import photos.albumen.host.lan.LanCodec
import photos.albumen.host.lan.LanDiscovery
import photos.albumen.host.lan.LibraryPhoto
import photos.albumen.host.lan.LibraryPresence
import photos.albumen.host.lan.LibrarySessionStore
import photos.albumen.host.lan.LibrarySnapshotStore
import photos.albumen.host.lan.LibrarySync
import photos.albumen.host.lan.MacLibrary
import photos.albumen.host.lan.NsdAlbumen
import photos.albumen.host.lan.PairOffer
import photos.albumen.host.lan.PairedLibrary
import photos.albumen.host.lan.PersonAlbum
import photos.albumen.host.lan.PhoneIdentity
import photos.albumen.host.lan.PlaceGroup
import photos.albumen.host.lan.ReconnectMachine
import photos.albumen.host.lan.ThumbnailDiskCache
import java.io.File

class AlbumenActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent { AlbumenApp() }
    }
}

private val Canvas = Color(0xFF14171C)
private val Ink = Color(0xFFE8EBEF)
private val Mute = Color(0xFF9EA6B3)
private val Select = Color(0xFF47669E)

private enum class Section(val title: String) {
    Photos("Photos"),
    Events("Events"),
    Places("Places"),
    People("People & Pets"),
    Devices("Devices & Backup"),
}

@Composable
private fun AlbumenApp() {
    val context = LocalContext.current
    var session by remember { mutableStateOf(LibrarySessionStore.load(context)) }
    MaterialTheme(colorScheme = darkColorScheme(background = Canvas, surface = Canvas, primary = Select, onBackground = Ink, onSurface = Ink)) {
        if (session == null) {
            PairScreen(onPaired = { paired ->
                LibrarySessionStore.save(context, paired)
                session = paired
            })
        } else {
            LibraryShell(session = session!!, onSession = { session = it }, onUnpair = {
                LibrarySessionStore.clear(context)
                LibrarySnapshotStore.remove(context.filesDir)
                photos.albumen.host.lan.OfflineEditQueue.remove(context.filesDir)
                session = null
            })
        }
    }
}

@Composable
private fun PairScreen(onPaired: (PairedLibrary) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var host by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("8080") }
    var code by remember { mutableStateOf("") }
    var name by remember { mutableStateOf(PhoneIdentity.deviceName(context)) }
    var message by remember { mutableStateOf("Scan the code on your Mac when Albumen is open there, or enter the address.") }
    val scan = rememberLauncherForActivityResult(ScanContract()) { result ->
        val text = result.contents ?: return@rememberLauncherForActivityResult
        val offer = LanCodec.parsePairLink(text)
        if (offer == null) {
            message = "That code is not an Albumen pairing link."
        } else {
            scope.launch {
                message = pair(context, offer, name, onPaired)
            }
        }
    }
    val camera = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) {
            scan.launch(ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt("Point at the pairing code"))
        } else {
            message = "Camera access lets Albumen read the pairing code. You can still type it."
        }
    }
    Column(Modifier.fillMaxSize().background(Canvas).padding(24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(ConnectionCopy.connectAffordance, color = Ink, style = MaterialTheme.typography.headlineSmall)
        Text(message, color = Mute)
        Button(onClick = { camera.launch(Manifest.permission.CAMERA) }) {
            Icon(Icons.Default.QrCodeScanner, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text("Scan QR code")
        }
        OutlinedTextField(host, { host = it }, label = { Text("Mac address") }, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(port, { port = it }, label = { Text("Port") }, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(code, { code = it }, label = { Text("Pairing code") }, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(name, { name = it }, label = { Text("This phone") }, modifier = Modifier.fillMaxWidth())
        Button(onClick = {
            val offer = LanCodec.parsePairLink(code) ?: LanCodec.manualOffer(host, port.toIntOrNull() ?: 0, code)
            if (offer == null) {
                message = "Enter the Mac address, port, and pairing code."
            } else {
                scope.launch { message = pair(context, offer, name, onPaired) }
            }
        }) { Text("Pair") }
    }
}

private suspend fun pair(context: android.content.Context, offer: PairOffer, name: String, onPaired: (PairedLibrary) -> Unit): String {
    PhoneIdentity.saveName(context, name)
    return try {
        val paired = withContext(Dispatchers.IO) {
            MacLibrary.pair(offer, PhoneIdentity.deviceName(context), PhoneIdentity.clientId(context))
        }
        onPaired(paired)
        "Paired with ${paired.libraryName}."
    } catch (error: Exception) {
        error.message ?: "Albumen could not pair with that Mac."
    }
}

@Composable
private fun LibraryShell(session: PairedLibrary, onSession: (PairedLibrary) -> Unit, onUnpair: () -> Unit) {
    var section by remember { mutableStateOf(Section.Photos) }
    var showDetail by remember { mutableStateOf(false) }
    val reach = MacReach(session, onSession)
    BoxWithConstraints(Modifier.fillMaxSize().background(Canvas)) {
        val wide = maxWidth >= 700.dp
        if (wide) {
            Row(Modifier.fillMaxSize()) {
                NavigationRail(containerColor = Color(0xFF1E2228)) {
                    Section.entries.forEach { item ->
                        NavigationRailItem(
                            selected = section == item,
                            onClick = { section = item },
                            icon = { Icon(if (item == Section.Places) Icons.Default.Place else Icons.Default.Photo, contentDescription = null) },
                            label = { Text(item.title) },
                        )
                    }
                }
                Column(Modifier.weight(1f)) {
                    ReachPill(reach, { showDetail = true })
                    SectionPage(session, section, onUnpair, reach.offline, Modifier.weight(1f))
                }
            }
        } else {
            Scaffold(
                containerColor = Canvas,
                bottomBar = {
                    NavigationBar(containerColor = Color(0xFF1E2228)) {
                        Section.entries.forEach { item ->
                            NavigationBarItem(
                                selected = section == item,
                                onClick = { section = item },
                                icon = { Icon(if (item == Section.Places) Icons.Default.Place else Icons.Default.Photo, contentDescription = null) },
                                label = { Text(item.title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                            )
                        }
                    }
                },
            ) { padding ->
                Column(Modifier.padding(padding)) {
                    ReachPill(reach, { showDetail = true })
                    SectionPage(session, section, onUnpair, reach.offline, Modifier.weight(1f))
                }
            }
        }
        if (showDetail) {
            Dialog(onDismissRequest = { showDetail = false }) {
                Column(Modifier.background(Color(0xFF1E2228)).padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(reach.pill.ifEmpty { ConnectionCopy.connectAffordance }, color = Ink, style = MaterialTheme.typography.titleMedium)
                    Text(ConnectionCopy.detail, color = Mute)
                    Text("${ConnectionCopy.cacheSizeTitle} · ${ByteCountText.line(reach.previewBytes)}", color = Ink)
                    TextButton(onClick = { showDetail = false }) { Text("Close") }
                }
            }
        }
    }
}

@Composable
private fun SectionPage(session: PairedLibrary, section: Section, onUnpair: () -> Unit, offline: Boolean, modifier: Modifier) {
    when (section) {
        Section.Photos -> PhotosPage(session, offline, modifier)
        Section.Events -> EventsPage(session, modifier)
        Section.Places -> PlacesPage(session, modifier)
        Section.People -> PeoplePage(session, modifier)
        Section.Devices -> DevicesPage(session, onUnpair, modifier)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PhotosPage(session: PairedLibrary, offline: Boolean, modifier: Modifier) {
    val context = LocalContext.current
    val library = remember(session) { MacLibrary(session) }
    var query by remember { mutableStateOf("") }
    var favorites by remember { mutableStateOf(false) }
    var favoritePaths by remember { mutableStateOf(emptySet<String>()) }
    var media by remember { mutableStateOf<String?>(null) }
    var open by remember { mutableStateOf<LibraryPhoto?>(null) }
    val cached = remember(session.baseUrl) { LibrarySnapshotStore.load(context.filesDir)?.photos().orEmpty() }
    val photos by produceState(cached, session, media) {
        val fetched = withContext(Dispatchers.IO) {
            try {
                if (media == null) library.catalog() else library.photos(media!!)
            } catch (_: Exception) {
                null
            }
        }
        if (fetched != null) value = fetched
    }
    val counts by produceState(emptyMap<String, Int>(), session) {
        value = withContext(Dispatchers.IO) {
            try {
                library.mediaCounts()
            } catch (_: Exception) {
                emptyMap()
            }
        }
    }
    LaunchedEffect(session) {
        favoritePaths = withContext(Dispatchers.IO) { library.favorites() }
    }
    val shown = photos.filter { photo ->
        (query.isBlank() || photo.name.contains(query, ignoreCase = true) || photo.day.contains(query)) &&
            (!favorites || photo.path in favoritePaths)
    }.take(600)
    Column(modifier.fillMaxSize()) {
        OutlinedTextField(query, { query = it }, label = { Text("Search") }, modifier = Modifier.fillMaxWidth().padding(12.dp))
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(favorites, { favorites = !favorites }, label = { Text("Favorites") })
            counts.filterValues { it > 0 }.keys.forEach { slug ->
                FilterChip(media == slug, { media = if (media == slug) null else slug }, label = { Text(LanCodec.mediaTitle(slug)) })
            }
        }
        LazyVerticalGrid(GridCells.Adaptive(120.dp), Modifier.padding(12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            items(shown, key = { it.path }) { photo ->
                Box {
                    RemoteThumb(library, photo.path, Modifier.size(120.dp).clip(RoundedCornerShape(6.dp)).clickable { open = photo })
                    val missingFull = remember(photo.path, offline) {
                        offline && !ThumbnailDiskCache.load(File(context.cacheDir, "albumen-thumbs")).originalIds().contains(photo.path)
                    }
                    if (missingFull) {
                        Box(Modifier.align(Alignment.BottomEnd).padding(6.dp).size(7.dp).background(Mute, CircleShape))
                    }
                }
            }
        }
    }
    open?.let { photo -> PhotoDetail(library, photo, offline) { open = null } }
}

@Composable
private fun EventsPage(session: PairedLibrary, modifier: Modifier) {
    val context = LocalContext.current
    val library = remember(session) { MacLibrary(session) }
    val cached = remember(session.baseUrl) { LibrarySnapshotStore.load(context.filesDir)?.photos().orEmpty() }
    val photos by produceState(cached, session) {
        val fetched = withContext(Dispatchers.IO) { try { library.catalog() } catch (_: Exception) { null } }
        if (fetched != null) value = fetched
    }
    val days = photos.groupBy { it.day.ifEmpty { "No date" } }.toSortedMap(compareByDescending { it })
    LazyColumn(modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        items(days.entries.toList()) { (day, group) ->
            Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(Color(0xFF1E2228)).padding(12.dp)) {
                Text(day, color = Ink, style = MaterialTheme.typography.titleMedium)
                Text("${group.size} items", color = Mute)
            }
        }
    }
}

@Composable
private fun PlacesPage(session: PairedLibrary, modifier: Modifier) {
    val context = LocalContext.current
    val library = remember(session) { MacLibrary(session) }
    val cached = remember(session.baseUrl) { LibrarySnapshotStore.load(context.filesDir)?.placeGroups().orEmpty() }
    val places by produceState(cached, session) {
        val fetched = withContext(Dispatchers.IO) { try { library.places() } catch (_: Exception) { null } }
        if (fetched != null) value = fetched
    }
    LazyColumn(modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        items(places) { place ->
            Text("${place.title} · ${place.paths.size}", color = Ink, modifier = Modifier.padding(vertical = 8.dp))
        }
    }
}

@Composable
private fun PeoplePage(session: PairedLibrary, modifier: Modifier) {
    val context = LocalContext.current
    val library = remember(session) { MacLibrary(session) }
    val scope = rememberCoroutineScope()
    var albums by remember { mutableStateOf(emptyList<photos.albumen.host.lan.PersonAlbum>()) }
    var rejected by remember { mutableStateOf(emptySet<String>()) }
    var open by remember { mutableStateOf<PersonAlbum?>(null) }
    var draft by remember { mutableStateOf("") }
    val cachedPeople = remember(session.baseUrl) { LibrarySnapshotStore.load(context.filesDir)?.personAlbums().orEmpty() }
    LaunchedEffect(session) {
        if (cachedPeople.isNotEmpty()) albums = cachedPeople
        withContext(Dispatchers.IO) {
            try {
                albums = library.people()
                rejected = library.rejectedPairs()
            } catch (_: Exception) {
                if (albums.isEmpty()) albums = cachedPeople
            }
        }
    }
    if (open != null) {
        val person = open!!
        val photos = remember(person) { person.members.map { LibraryPhoto(it, it.substringAfterLast('/'), "", "photo", emptyList(), null, null) } }
        Column(modifier.fillMaxSize().padding(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = { open = null }) { Text("People") }
                OutlinedTextField(draft.ifEmpty { person.name }, { draft = it }, label = { Text("Name") }, modifier = Modifier.weight(1f))
                TextButton(onClick = {
                    scope.launch(Dispatchers.IO) { try { library.renamePerson(person.id, draft) } catch (_: Exception) {} }
                }) { Text("Save") }
            }
            LazyVerticalGrid(GridCells.Adaptive(120.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                items(photos) { photo -> RemoteThumb(library, photo.path, Modifier.size(120.dp)) }
            }
        }
        return
    }
    val hints = LanCodec.mergeHints(albums, rejected)
    LazyColumn(modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (hints.isNotEmpty()) {
            item { Text("Merge Suggestions (${hints.size})", color = Ink, style = MaterialTheme.typography.titleMedium) }
        }
        items(albums.sortedByDescending { it.favorite }) { album ->
            Row(Modifier.fillMaxWidth().clickable { draft = album.name; open = album }.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(48.dp).clip(CircleShape).background(Select), contentAlignment = Alignment.Center) {
                    Text(album.name.ifEmpty { "?" }.take(1), color = Ink)
                }
                Spacer(Modifier.width(12.dp))
                Column {
                    Text(album.name.ifEmpty { "Unnamed" }, color = Ink)
                    Text("${album.members.size} photos", color = Mute)
                }
            }
        }
    }
}

@Composable
private fun DevicesPage(session: PairedLibrary, onUnpair: () -> Unit, modifier: Modifier) {
    val context = LocalContext.current
    val library = remember(session) { MacLibrary(session) }
    val scope = rememberCoroutineScope()
    var board by remember { mutableStateOf<DeviceBoard?>(null) }
    var archive by remember { mutableStateOf(false) }
    var source by remember { mutableStateOf(true) }
    var viewer by remember { mutableStateOf(true) }
    var wifi by remember { mutableStateOf(LibrarySessionStore.wifiBackup(context)) }
    var status by remember { mutableStateOf("This phone can send originals to your Mac.") }
    LaunchedEffect(session) {
        board = withContext(Dispatchers.IO) { try { library.devices() } catch (_: Exception) { null } }
        board?.paired?.firstOrNull { it.id == session.deviceId }?.let {
            archive = it.archive
            source = it.source
            viewer = it.viewer
        }
    }
    Column(modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(session.libraryName, color = Ink, style = MaterialTheme.typography.titleLarge)
        Text(
            "${ConnectionCopy.cacheSizeTitle} · ${ByteCountText.line(ThumbnailDiskCache.load(File(context.cacheDir, "albumen-thumbs")).totalBytes)}",
            color = Mute,
        )
        Text(PhoneIdentity.deviceName(context), color = Mute)
        RoleRow("Archive", archive) { archive = it }
        RoleRow("Source", source) { source = it }
        RoleRow("Viewer", viewer) { viewer = it }
        Button(onClick = {
            scope.launch(Dispatchers.IO) {
                try {
                    library.updateRoles(session.deviceId, archive, source, viewer, PhoneIdentity.deviceName(context))
                    status = "Roles saved."
                } catch (error: Exception) {
                    status = error.message ?: "Albumen could not save those roles."
                }
            }
        }) { Text("Save roles") }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Automatic backup on Wi-Fi", color = Ink, modifier = Modifier.weight(1f))
            Switch(wifi, {
                wifi = it
                LibrarySessionStore.setWifiBackup(context, it)
            })
        }
        Button(onClick = {
            scope.launch {
                status = backupNow(context, library)
            }
        }) { Text("Back up now") }
        Text(status, color = Mute)
        TextButton(onClick = onUnpair) { Text("Unpair") }
    }
}

@Composable
private fun RoleRow(title: String, on: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(title, color = Ink, modifier = Modifier.weight(1f))
        Switch(on, change)
    }
}

@Composable
private fun PhotoDetail(library: MacLibrary, photo: LibraryPhoto, offline: Boolean, onClose: () -> Unit) {
    val context = LocalContext.current
    var info by remember { mutableStateOf(false) }
    var sidecars by remember { mutableStateOf("") }
    var rating by remember { mutableStateOf(0) }
    Dialog(onDismissRequest = onClose) {
        Column(Modifier.fillMaxSize().background(Color.Black).padding(12.dp)) {
            Row {
                TextButton(onClick = onClose) { Text("Close") }
                TextButton(onClick = {
                    info = true
                    kotlinx.coroutines.CoroutineScope(Dispatchers.IO).launch {
                        val text = try { library.sidecars(photo.path) } catch (error: Exception) { error.message.orEmpty() }
                        withContext(Dispatchers.Main) { sidecars = text }
                    }
                }) { Text("Info") }
                Spacer(Modifier.weight(1f))
                Icon(Icons.Default.FavoriteBorder, contentDescription = "Favorite", tint = Ink, modifier = Modifier.clickable {
                    kotlinx.coroutines.CoroutineScope(Dispatchers.IO).launch {
                        try {
                            library.annotate(photo.path, true, null)
                        } catch (_: Exception) {
                            LibrarySync.enqueueAnnotation(context.filesDir, photo.path, true, null)
                        }
                    }
                })
            }
            if (photo.kind == "video") {
                VideoPane(library, photo)
            } else {
                RemoteThumb(library, photo.path, Modifier.weight(1f).fillMaxWidth(), thumb = false)
            }
            Row {
                (1..5).forEach { star ->
                    Icon(
                        Icons.Default.Star,
                        contentDescription = "$star stars",
                        tint = if (star <= rating) Color(0xFFDCC06B) else Mute,
                        modifier = Modifier.clickable {
                            rating = star
                            kotlinx.coroutines.CoroutineScope(Dispatchers.IO).launch {
                                try {
                                    library.annotate(photo.path, null, star)
                                } catch (_: Exception) {
                                    LibrarySync.enqueueAnnotation(context.filesDir, photo.path, null, star)
                                }
                            }
                        },
                    )
                }
            }
            Text(photo.name, color = Ink)
            val fullHere = remember(photo.path) {
                ThumbnailDiskCache.load(File(context.cacheDir, "albumen-thumbs")).originalIds().contains(photo.path)
            }
            if (offline && !fullHere) {
                Text(ConnectionCopy.originalInline, color = Mute)
            }
            if (info) {
                Text(sidecars.ifEmpty { "Reading sidecars…" }, color = Mute, modifier = Modifier.height(160.dp))
            }
        }
    }
}

@Composable
private fun VideoPane(library: MacLibrary, photo: LibraryPhoto) {
    val context = LocalContext.current
    val player = remember(photo.path) {
        val factory = DefaultHttpDataSource.Factory().setDefaultRequestProperties(mapOf("Authorization" to "Bearer ${library.bearer()}"))
        val item = MediaItem.fromUri(library.mediaUrl(photo.path))
        ExoPlayer.Builder(context).build().apply {
            setMediaSource(ProgressiveMediaSource.Factory(factory).createMediaSource(item))
            prepare()
        }
    }
    androidx.compose.ui.viewinterop.AndroidView(
        factory = { PlayerView(it).apply { this.player = player } },
        modifier = Modifier.fillMaxWidth().height(280.dp),
    )
}

@Composable
private fun RemoteThumb(library: MacLibrary, path: String, modifier: Modifier, thumb: Boolean = true) {
    val context = LocalContext.current
    val bitmap by produceState<android.graphics.Bitmap?>(null, path, thumb) {
        value = withContext(Dispatchers.IO) {
            val directory = File(context.cacheDir, "albumen-thumbs")
            val cache = ThumbnailDiskCache.load(directory)
            val id = if (thumb) path else ThumbnailDiskCache.FULL_PREFIX + path
            val cached = cache.read(id, System.currentTimeMillis(), directory)
            if (cached != null) {
                BitmapFactory.decodeByteArray(cached, 0, cached.size)
            } else {
                try {
                    val bytes = library.bytes(path, thumb)
                    cache.store(id, bytes, System.currentTimeMillis(), directory)
                    BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
                } catch (_: Exception) {
                    null
                }
            }
        }
    }
    if (bitmap != null) {
        Image(bitmap!!.asImageBitmap(), contentDescription = path, modifier = modifier, contentScale = ContentScale.Crop)
    } else {
        Box(modifier.background(Color(0xFF2A3038)))
    }
}

private suspend fun backupNow(context: android.content.Context, library: MacLibrary): String {
    val blocked = CameraRoll.permissionBlock(context)
    if (blocked != null) return blocked
    return withContext(Dispatchers.IO) {
        try {
            val page = CameraRoll.page(context.contentResolver, 0, 8)
            if (page.isEmpty()) return@withContext "No new photos on this phone."
            val cache = File(context.cacheDir, "originals").apply { mkdirs() }
            val spools = page.map { CameraRoll.spool(context.contentResolver, it, cache) }
            val present = library.present(spools.map { it.sha256 })
            var sent = 0
            for (spool in spools) {
                if (spool.sha256.lowercase() in present) continue
                val code = library.uploadOriginal(spool.filename, spool.sha256, spool.file.readBytes())
                if (code in 200..299) sent += 1
                spool.file.delete()
            }
            "Backed up $sent items."
        } catch (error: Exception) {
            error.message ?: "Albumen could not back up from this phone."
        }
    }
}

private data class ReachUi(val pill: String, val offline: Boolean, val previewBytes: Int)

@Composable
private fun ReachPill(reach: ReachUi, onClick: () -> Unit) {
    if (reach.pill.isEmpty()) return
    Text(
        reach.pill,
        color = Ink,
        modifier = Modifier
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .clip(RoundedCornerShape(20.dp))
            .background(Color(0xFF2A3038))
            .clickable(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 6.dp),
    )
}

@Composable
private fun MacReach(session: PairedLibrary, onSession: (PairedLibrary) -> Unit): ReachUi {
    val context = LocalContext.current
    val machine = remember(session.deviceId) { ReconnectMachine() }
    var pill by remember { mutableStateOf("") }
    var offline by remember { mutableStateOf(false) }
    var previewBytes by remember { mutableStateOf(0) }
    DisposableEffect(session.hostId, session.baseUrl) {
        val nsd = NsdAlbumen(context) { host, port, deviceId ->
            if (!LanDiscovery.accept(deviceId, session.hostId)) return@NsdAlbumen
            val base = LanDiscovery.baseUrl(host, port)
            if (base.isEmpty() || base == session.baseUrl) return@NsdAlbumen
            val next = session.copy(baseUrl = base, hostId = deviceId)
            LibrarySessionStore.save(context, next)
            android.os.Handler(android.os.Looper.getMainLooper()).post { onSession(next) }
        }
        nsd.start()
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                machine.wake()
            }
        }
        try {
            connectivity?.registerNetworkCallback(NetworkRequest.Builder().build(), callback)
        } catch (_: Exception) {
        }
        onDispose {
            nsd.stop()
            try {
                connectivity?.unregisterNetworkCallback(callback)
            } catch (_: Exception) {
            }
        }
    }
    LaunchedEffect(session.baseUrl, session.token) {
        val directory = context.filesDir
        val snapshot = LibrarySnapshotStore.load(directory)
        var step = machine.launch(true, snapshot != null)
        pill = step.pill
        offline = step.presence != LibraryPresence.Online
        while (true) {
            val host = withContext(Dispatchers.IO) {
                try {
                    LibrarySync.refresh(MacLibrary(session), session, directory)
                } catch (_: Exception) {
                    null
                }
            }
            if (!host.isNullOrEmpty() && host != session.hostId) {
                val next = session.copy(hostId = host)
                LibrarySessionStore.save(context, next)
                onSession(next)
            }
            step = if (host != null) machine.reached() else machine.unreachable()
            pill = step.pill
            offline = step.presence != LibraryPresence.Online
            previewBytes = ThumbnailDiskCache.load(File(context.cacheDir, "albumen-thumbs")).totalBytes
            delay((maxOf(step.delaySeconds, 0.2) * 1000).toLong())
        }
    }
    return ReachUi(pill, offline, previewBytes)
}
