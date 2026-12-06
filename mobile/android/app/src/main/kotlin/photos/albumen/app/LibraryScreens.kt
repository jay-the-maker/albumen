// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Shapes
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private val Black = Color(0xFF000000)
private val White = Color(0xFFFFFFFF)
private val Grey = Color(0xFF8A8A8A)
private val Line = Color(0xFF2A2A2A)
private val Square = RoundedCornerShape(0.dp)

enum class AlbumenSection { Library, Backup }

@Composable
fun AlbumenTheme(content: @Composable () -> Unit) {
    val scheme = darkColorScheme(
        background = Black,
        surface = Black,
        surfaceVariant = Color(0xFF111111),
        onBackground = White,
        onSurface = White,
        onSurfaceVariant = Grey,
        primary = White,
        onPrimary = Black,
        secondary = Grey,
        onSecondary = Black,
        outline = Line,
    )
    MaterialTheme(
        colorScheme = scheme,
        shapes = Shapes(
            extraSmall = Square,
            small = Square,
            medium = Square,
            large = Square,
            extraLarge = Square,
        ),
        content = content,
    )
}

@Composable
fun AlbumenChrome(
    section: AlbumenSection,
    onSection: (AlbumenSection) -> Unit,
    onAddress: () -> Unit,
    message: String,
    content: @Composable () -> Unit,
) {
    Column(
        Modifier
            .fillMaxSize()
            .background(Black)
            .windowInsetsPadding(WindowInsets.systemBars),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "Albumen",
                color = White,
                fontSize = 20.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier.weight(1f),
            )
            Text("Address", color = White, modifier = Modifier.clickable(onClick = onAddress))
        }
        Row(Modifier.padding(horizontal = 16.dp)) {
            SectionLabel("Library", section == AlbumenSection.Library) {
                onSection(AlbumenSection.Library)
            }
            Spacer(Modifier.width(20.dp))
            SectionLabel("Backup", section == AlbumenSection.Backup) {
                onSection(AlbumenSection.Backup)
            }
        }
        Box(Modifier.fillMaxWidth().height(1.dp).background(Line))
        Box(Modifier.weight(1f).fillMaxWidth()) { content() }
        if (message.isNotBlank()) {
            Text(
                message,
                color = Grey,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 8.dp),
            )
        }
    }
}

@Composable
private fun SectionLabel(title: String, selected: Boolean, onClick: () -> Unit) {
    Column(Modifier.clickable(onClick = onClick).padding(bottom = 8.dp)) {
        Text(title, color = if (selected) White else Grey, fontSize = 15.sp)
        Box(
            Modifier
                .padding(top = 6.dp)
                .height(1.dp)
                .width(if (selected) 48.dp else 0.dp)
                .background(White),
        )
    }
}

@Composable
fun EventCoverGrid(
    events: List<LibraryEvent>,
    imageFor: @Composable (LibraryPhoto) -> ImageBitmap?,
    onOpen: (LibraryEvent) -> Unit,
    hasMore: Boolean,
    loading: Boolean,
    onNearEnd: () -> Unit,
) {
    if (events.isEmpty() && !loading) {
        Text(
            "This library has no pictures yet.",
            color = Grey,
            modifier = Modifier.padding(16.dp),
        )
        return
    }
    LazyVerticalGrid(
        columns = GridCells.Adaptive(140.dp),
        modifier = Modifier.fillMaxSize(),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
        contentPadding = PaddingValues(2.dp),
    ) {
        items(events, key = { event -> "cover-${event.id}" }) { event ->
            Column(Modifier.clickable { onOpen(event) }.padding(bottom = 12.dp)) {
                Box(
                    Modifier
                        .fillMaxWidth()
                        .aspectRatio(1f)
                        .background(Color(0xFF111111)),
                ) {
                    val photo = event.photos.firstOrNull()
                    val image = if (photo == null) null else imageFor(photo)
                    if (image != null) {
                        Image(
                            image,
                            contentDescription = event.name,
                            modifier = Modifier.fillMaxSize(),
                            contentScale = ContentScale.Crop,
                        )
                    }
                }
                Text(
                    event.name,
                    color = White,
                    fontSize = 14.sp,
                    modifier = Modifier.padding(top = 8.dp, start = 2.dp, end = 2.dp),
                )
                Text(
                    event.countLabel,
                    color = Grey,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(start = 2.dp, end = 2.dp),
                )
            }
        }
        if (hasMore) {
            item(key = "more-events", span = { GridItemSpan(maxLineSpan) }) {
                Text(
                    if (loading) "Reading the library…" else "More",
                    color = Grey,
                    modifier = Modifier.padding(16.dp).clickable(enabled = !loading, onClick = onNearEnd),
                )
                LaunchedEffect(events.size) { onNearEnd() }
            }
        }
    }
}

@Composable
fun EventPictures(
    event: LibraryEvent,
    imageFor: @Composable (LibraryPhoto) -> ImageBitmap?,
    onOpen: (LibraryPhoto) -> Unit,
    onBack: () -> Unit,
) {
    Column(Modifier.fillMaxSize().background(Black)) {
        Text(
            "Events",
            color = White,
            modifier = Modifier.clickable(onClick = onBack).padding(horizontal = 16.dp, vertical = 12.dp),
        )
        Text(
            event.name,
            color = White,
            fontSize = 16.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier.padding(horizontal = 16.dp),
        )
        Text(
            "${event.span}  ${event.countLabel}",
            color = Grey,
            fontSize = 13.sp,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
        )
        LazyVerticalGrid(
            columns = GridCells.Adaptive(140.dp),
            modifier = Modifier.fillMaxSize(),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
            contentPadding = PaddingValues(2.dp),
        ) {
            items(event.photos, key = { photo -> "pic-${event.id}-${photo.path}" }) { photo ->
                val image = imageFor(photo)
                Box(
                    Modifier
                        .aspectRatio(1f)
                        .background(Color(0xFF111111))
                        .clickable { onOpen(photo) },
                ) {
                    if (image != null) {
                        Image(
                            image,
                            contentDescription = photo.path,
                            modifier = Modifier.fillMaxSize(),
                            contentScale = ContentScale.Crop,
                        )
                    }
                }
            }
        }
    }
}

@Composable
fun EventGrid(
    events: List<LibraryEvent>,
    imageFor: @Composable (LibraryPhoto) -> ImageBitmap?,
    onOpen: (LibraryPhoto) -> Unit,
    hasMore: Boolean,
    loading: Boolean,
    onNearEnd: () -> Unit,
) {
    if (events.isEmpty() && !loading) {
        Text(
            "This library has no pictures yet.",
            color = Grey,
            modifier = Modifier.padding(16.dp),
        )
        return
    }
    LazyVerticalGrid(
        columns = GridCells.Adaptive(108.dp),
        modifier = Modifier.fillMaxSize(),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
        contentPadding = PaddingValues(2.dp),
    ) {
        events.forEachIndexed { index, event ->
            item(key = "h-$index-${event.id}", span = { GridItemSpan(maxLineSpan) }) {
                Column(
                    Modifier
                        .fillMaxWidth()
                        .padding(start = 12.dp, end = 12.dp, top = 20.dp, bottom = 8.dp),
                ) {
                    Text(event.name, color = White, fontSize = 16.sp, fontWeight = FontWeight.Medium)
                    Text("${event.span}  ${event.countLabel}", color = Grey, fontSize = 13.sp)
                }
            }
            items(event.photos, key = { photo -> "p-$index-${photo.path}" }) { photo ->
                val image = imageFor(photo)
                Box(
                    Modifier
                        .aspectRatio(1f)
                        .background(Color(0xFF111111))
                        .clickable { onOpen(photo) },
                ) {
                    if (image != null) {
                        Image(
                            image,
                            contentDescription = event.name,
                            modifier = Modifier.fillMaxSize(),
                            contentScale = ContentScale.Crop,
                        )
                    }
                }
            }
        }
        if (hasMore) {
            item(key = "more", span = { GridItemSpan(maxLineSpan) }) {
                Text(
                    if (loading) "Reading the library…" else "More",
                    color = Grey,
                    modifier = Modifier
                        .padding(16.dp)
                        .clickable(enabled = !loading, onClick = onNearEnd),
                )
                LaunchedEffect(events.size) { onNearEnd() }
            }
        }
    }
}

@Composable
fun AddressForm(initial: String, onSave: (String) -> Unit, onLibrary: (() -> Unit)?) {
    Column(
        Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
    ) {
        Text(
            "Albumen reads this library and does not change the files.",
            color = Grey,
            modifier = Modifier.padding(bottom = 16.dp),
        )
        var text = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf(initial) }
        SquareField(
            value = text.value,
            onValue = { text.value = it },
            label = "Library address",
            password = false,
        )
        Spacer(Modifier.height(12.dp))
        SquareButton("Save", filled = true) { onSave(text.value) }
        if (onLibrary != null) {
            Spacer(Modifier.height(12.dp))
            SquareButton("Library", filled = false, onClick = onLibrary)
        }
    }
}

@Composable
fun BackupForm(
    allowAll: Boolean,
    status: String,
    onAllowAll: () -> Unit,
    onSave: (endpoint: String, user: String, password: String) -> Unit,
    onPair: (uri: String, fingerprint: String) -> Unit,
) {
    val endpoint = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf("") }
    val user = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf("") }
    val password = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf("") }
    val pairing = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf("") }
    val fingerprint = androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf("") }
    Column(
        Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
    ) {
        Text(BackupLaunch.INTRO, color = Grey, modifier = Modifier.padding(bottom = 16.dp))
        SquareField(endpoint.value, { endpoint.value = it }, "Receiver", password = false)
        Spacer(Modifier.height(8.dp))
        SquareField(user.value, { user.value = it }, "User", password = false)
        Spacer(Modifier.height(8.dp))
        SquareField(password.value, { password.value = it }, "Receiver password", password = true)
        Spacer(Modifier.height(12.dp))
        SquareButton("Save and back up", filled = true) {
            val secret = password.value
            password.value = ""
            onSave(endpoint.value, user.value, secret)
        }
        Spacer(Modifier.height(20.dp))
        SquareField(pairing.value, { pairing.value = it }, "Pairing code", password = false)
        Spacer(Modifier.height(8.dp))
        SquareField(fingerprint.value, { fingerprint.value = it }, "Certificate fingerprint", password = false)
        Spacer(Modifier.height(12.dp))
        SquareButton("Pair", filled = false) { onPair(pairing.value, fingerprint.value) }
        if (allowAll) {
            Spacer(Modifier.height(12.dp))
            SquareButton("Allow all", filled = true, onClick = onAllowAll)
        }
        if (status.isNotBlank()) {
            Spacer(Modifier.height(16.dp))
            Text(status, color = White, fontFamily = FontFamily.Monospace, fontSize = 13.sp)
        }
    }
}

@Composable
fun Viewer(image: ImageBitmap?, onClose: () -> Unit) {
    Box(Modifier.fillMaxSize().background(Black).clickable(onClick = onClose)) {
        if (image != null) {
            Image(
                image,
                contentDescription = "Picture",
                modifier = Modifier.fillMaxSize(),
                contentScale = ContentScale.Fit,
            )
        }
        Text(
            "Library",
            color = White,
            modifier = Modifier
                .align(Alignment.TopStart)
                .padding(16.dp)
                .background(Black)
                .clickable(onClick = onClose)
                .padding(8.dp),
        )
    }
}

@Composable
private fun SquareField(value: String, onValue: (String) -> Unit, label: String, password: Boolean) {
    OutlinedTextField(
        value = value,
        onValueChange = onValue,
        label = { Text(label) },
        singleLine = true,
        shape = Square,
        visualTransformation = if (password) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
        keyboardOptions = KeyboardOptions(
            keyboardType = if (password) KeyboardType.Password else KeyboardType.Uri,
            autoCorrectEnabled = false,
        ),
        colors = OutlinedTextFieldDefaults.colors(
            focusedBorderColor = White,
            unfocusedBorderColor = Grey,
            focusedTextColor = White,
            unfocusedTextColor = White,
            cursorColor = White,
            focusedLabelColor = White,
            unfocusedLabelColor = Grey,
            focusedContainerColor = Black,
            unfocusedContainerColor = Black,
        ),
        modifier = Modifier.fillMaxWidth(),
    )
}

@Composable
private fun SquareButton(text: String, filled: Boolean, onClick: () -> Unit) {
    Button(
        onClick = onClick,
        shape = Square,
        elevation = ButtonDefaults.buttonElevation(0.dp, 0.dp, 0.dp, 0.dp, 0.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = if (filled) White else Black,
            contentColor = if (filled) Black else White,
        ),
        border = if (filled) null else androidx.compose.foundation.BorderStroke(1.dp, White),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
        modifier = if (filled) Modifier else Modifier.border(1.dp, White),
    ) {
        Text(text)
    }
}
