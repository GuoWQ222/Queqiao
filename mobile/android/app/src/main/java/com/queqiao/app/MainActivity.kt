package com.queqiao.app

import android.app.Activity
import android.Manifest
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

class MainActivity : ComponentActivity() {
    internal var sessionControllers: Controllers? = null

    // A Compose overlay can take focus away from the video, including the page used to test a pad.
    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        sessionControllers?.key(event) == true || super.dispatchKeyEvent(event)

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        sessionControllers?.motion(event) == true || super.dispatchGenericMotionEvent(event)

    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        SmallWindow.shown.value = isInPictureInPictureMode
    }

    /** Leaving the app during a session: the small window by itself when chosen (Android 12+ does it from its params). */
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT < 31 && SmallWindow.auto) enterSmallWindow(this)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val engine = Engine.get(this)
        setContent {
            QueqiaoTheme {
                val screen by engine.screen.collectAsState()
                // What the file transfers have to say (a file that cannot go, one cut off by the session's end).
                val note by engine.note.collectAsState()
                androidx.compose.runtime.LaunchedEffect(note) {
                    note?.let {
                        android.widget.Toast.makeText(this@MainActivity, it.text, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
                when (val s = screen) {
                    Screen.Login -> LoginScreen(engine)
                    Screen.Devices -> {
                        // The update page in place of the device list while an update is looked for, downloaded
                        // or installed ("Check for updates" in its menu).
                        val update by Updates.state.collectAsState()
                        if (update == UpdateState.Idle) DevicesScreen(engine) else UpdatePage()
                    }
                    is Screen.Session -> {
                        // The phone stays awake while it shows the PC.
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        SessionScreen(engine, s.device) {
                            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        }
                    }
                }
            }
        }
    }
}

/** The night-blue band with the magpie and the name, as the desktop sidebar's top. */
@Composable
fun Header(subtitle: String, trailing: @Composable () -> Unit = {}) {
    Box(
        Modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(listOf(Q.HeroTop, Q.Night)))
            .statusBarsPadding()
            .padding(horizontal = 20.dp, vertical = 16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Image(painterResource(R.drawable.magpie), null, Modifier.size(36.dp))
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.app_name), color = Q.NightText, fontSize = 20.sp, fontWeight = FontWeight.Bold)
                Text(subtitle, color = Q.NightMuted, fontSize = 13.sp)
            }
            trailing()
        }
    }
}

@Composable
fun GoldButton(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, onClick: () -> Unit) {
    Button(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.height(46.dp),
        shape = RoundedCornerShape(8.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = Q.Gold,
            contentColor = Q.OnGold,
            disabledContainerColor = Q.Disabled,
        ),
    ) {
        Text(text, fontWeight = FontWeight.Bold, fontSize = 16.sp)
    }
}

/**
 * Logging in and signing up, two pages as on the desktop (the user, 2026-11-27: "separate the login and signup page"):
 * "Log in" only logs in to an account that exists; "Create account" asks for the password twice and checks the
 * server's rules first (the core's sign_up). A link under the button goes from one page to the other. The server is
 * the one the app was built for; its fields show only in a build without one (a developer's, the tests'), with no
 * way to another server otherwise (2026-11-27: a way for a scammer to talk someone onto theirs).
 */
@Composable
fun LoginScreen(engine: Engine) {
    val busy by engine.busy.collectAsState()
    val error by engine.error.collectAsState()
    val showServer = BuildConfig.DEFAULT_SERVER.isEmpty() || BuildConfig.DEFAULT_PIN.isEmpty()
    // A restored login screen may come from a previous APK. Only restore
    // editable fields. A packaged server always uses this build's matching pin.
    var enteredServer by rememberSaveable { mutableStateOf(BuildConfig.DEFAULT_SERVER) }
    var enteredPin by rememberSaveable { mutableStateOf(BuildConfig.DEFAULT_PIN) }
    val server = if (showServer) enteredServer else BuildConfig.DEFAULT_SERVER
    val pin = if (showServer) enteredPin else BuildConfig.DEFAULT_PIN
    var user by rememberSaveable { mutableStateOf("") }
    var password by rememberSaveable { mutableStateOf("") }
    var repeat by rememberSaveable { mutableStateOf("") }
    // The sign-up page (else the login page).
    var signUp by rememberSaveable { mutableStateOf(false) }
    val ready = !busy && user.isNotBlank() && password.isNotEmpty() && server.isNotBlank() &&
        (!signUp || repeat.isNotEmpty())
    val submit = {
        if (ready) {
            if (signUp) engine.signUp(server, pin, user, password, repeat) else engine.logIn(server, pin, user, password)
        }
    }
    // To the other page: the password typed again is cleared, and so is what the last page was told.
    val switchPage = {
        signUp = !signUp
        repeat = ""
        engine.clearError()
    }
    // Back on the sign-up page goes to the login page.
    BackHandler(enabled = signUp && !busy) { switchPage() }
    // The keyboard's Go key on the last field sends the form (the button may sit under the keyboard).
    val go = KeyboardActions(onGo = { submit() })
    Column(Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Color.White).imePadding()) {
        Header(stringResource(R.string.login_subtitle))
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                stringResource(if (signUp) R.string.create_account else R.string.login_title),
                color = Q.Text, fontSize = 22.sp, fontWeight = FontWeight.Bold,
            )
            Text(
                stringResource(if (signUp) R.string.sign_up_hint else R.string.login_hint),
                color = Q.Secondary, fontSize = 14.sp,
            )
            OutlinedTextField(
                user, { user = it }, Modifier.fillMaxWidth().testTag("user"),
                label = { Text(stringResource(R.string.user)) }, singleLine = true,
            )
            OutlinedTextField(
                password, { password = it }, Modifier.fillMaxWidth().testTag("password"),
                label = { Text(stringResource(R.string.password)) }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Password,
                    imeAction = if (signUp || showServer) ImeAction.Next else ImeAction.Go,
                ),
                keyboardActions = go,
            )
            if (signUp) {
                OutlinedTextField(
                    repeat, { repeat = it }, Modifier.fillMaxWidth().testTag("repeat"),
                    label = { Text(stringResource(R.string.repeat_password)) }, singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Password,
                        imeAction = if (showServer) ImeAction.Next else ImeAction.Go,
                    ),
                    keyboardActions = go,
                )
            }
            if (showServer) {
                OutlinedTextField(
                    server, { enteredServer = it }, Modifier.fillMaxWidth().testTag("server"),
                    label = { Text(stringResource(R.string.server)) }, singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                )
                OutlinedTextField(
                    pin, { enteredPin = it }, Modifier.fillMaxWidth().testTag("pin"),
                    label = { Text(stringResource(R.string.pin)) }, singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                    keyboardActions = go,
                )
            }
            if (error.isNotEmpty()) {
                Text(error, color = Q.Danger, fontSize = 14.sp, modifier = Modifier.testTag("error"))
            } else if (signUp) {
                // The sign-up page says the rules for a new user name (as the desktop's status line).
                Text(stringResource(R.string.name_rules), color = Q.Secondary, fontSize = 13.sp)
            }
            GoldButton(
                stringResource(if (signUp) R.string.create_account else R.string.log_in),
                Modifier.fillMaxWidth().testTag(if (signUp) "create_account" else "login"), enabled = ready,
            ) { submit() }
            Text(
                stringResource(if (signUp) R.string.to_log_in else R.string.to_sign_up),
                color = if (busy) Q.Disabled else Q.Accent, fontSize = 14.sp,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(enabled = !busy) { switchPage() }
                    .padding(vertical = 6.dp)
                    .testTag("switch_page"),
            )
            if (busy) {
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator(color = Q.Accent, modifier = Modifier.size(28.dp))
                }
            }
        }
        Spacer(Modifier.weight(1f))
        Text(
            stringResource(R.string.copyright), color = Q.Secondary, fontSize = 12.sp,
            modifier = Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = 12.dp),
            textAlign = androidx.compose.ui.text.style.TextAlign.Center,
        )
    }
}

@Composable
fun DevicesScreen(engine: Engine) {
    // Notifications asked for once (Android 13+), here after logging in: security notices (a new device on the
    // account) are the phone's notifications (SecurityNotices). The same mark as the file transfers' ask (FilesScreen).
    val context = LocalContext.current
    val notifyAsk = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    LaunchedEffect(Unit) {
        val prefs = context.getSharedPreferences("files", Context.MODE_PRIVATE)
        if (Build.VERSION.SDK_INT >= 33 && !prefs.getBoolean("asked_notifications", false) &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            prefs.edit().putBoolean("asked_notifications", true).apply()
            notifyAsk.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    val devices by engine.devices.collectAsState()
    val error by engine.error.collectAsState()
    var menu by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf<Device?>(null) }
    var renaming by remember { mutableStateOf<Device?>(null) }
    // Connect on a PC another device of the account controls: asked first (Take Control).
    var takingOver by remember { mutableStateOf<Device?>(null) }
    // The device to take over is for files only (Files in its menu).
    var takingOverFiles by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Color.White)) {
        Header(stringResource(R.string.my_devices)) {
            Box {
                Text(
                    "⋮", color = Q.NightText, fontSize = 24.sp,
                    modifier = Modifier.clickable { menu = true }.padding(8.dp).testTag("menu"),
                )
                DropdownMenu(menu, { menu = false }) {
                    // The app's own updates, with its version (not in the Google Play build: Google Play updates it).
                    if (BuildConfig.SELF_UPDATE) {
                        DropdownMenuItem({ Text(stringResource(R.string.update_check, BuildConfig.VERSION_NAME)) }, {
                            menu = false
                            Updates.check(context)
                        }, Modifier.testTag("check_updates"))
                    }
                    DropdownMenuItem({ Text(stringResource(R.string.log_out)) }, {
                        menu = false
                        engine.logOut()
                    })
                }
            }
        }
        if (error.isNotEmpty()) {
            Text(error, color = Q.Danger, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
        }
        val others = devices.filter { it.id != engine.ownDeviceId }
        LazyColumn(
            Modifier.fillMaxSize().navigationBarsPadding().imePadding().testTag("devices"),
            contentPadding = androidx.compose.foundation.layout.PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (others.isEmpty()) {
                item {
                    Text(
                        stringResource(R.string.no_devices), color = Q.Secondary, fontSize = 15.sp,
                        modifier = Modifier.padding(vertical = 24.dp, horizontal = 8.dp),
                    )
                }
            }
            items(others, key = { it.id }) { device ->
                DeviceCard(
                    device,
                    // This phone's own session that the app's last run left behind is taken over unasked.
                    onConnect = {
                        takingOverFiles = false
                        if (device.controlledBy.isNotEmpty() && !engine.heldByLastRun(device)) {
                            takingOver = device
                        } else {
                            engine.connect(device, takeOver = device.controlledBy.isNotEmpty())
                        }
                    },
                    onFiles = {
                        takingOverFiles = true
                        if (device.controlledBy.isNotEmpty() && !engine.heldByLastRun(device)) {
                            takingOver = device
                        } else {
                            engine.connect(device, takeOver = device.controlledBy.isNotEmpty(), filesOnly = true)
                        }
                    },
                    onWake = { engine.wake(device) },
                    onRemove = { removing = device },
                    onRename = { renaming = device },
                    onEndControl = { engine.endControl(device) },
                )
            }
            item { HelpCard(engine) }
        }
    }
    renaming?.let { device ->
        var name by remember(device.id) { mutableStateOf(device.name) }
        AlertDialog(
            onDismissRequest = { renaming = null },
            title = { Text(stringResource(R.string.rename_title, device.name)) },
            text = {
                Column {
                    Text(stringResource(R.string.rename_hint), color = Q.Secondary, fontSize = 13.sp)
                    OutlinedTextField(
                        name, { if (it.length <= 32) name = it }, Modifier.fillMaxWidth().testTag("rename_field"),
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                TextButton({
                    engine.renameDevice(device, name)
                    renaming = null
                }, Modifier.testTag("rename_ok")) { Text(stringResource(R.string.rename)) }
            },
            dismissButton = { TextButton({ renaming = null }) { Text(stringResource(R.string.cancel)) } },
        )
    }
    removing?.let { device ->
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text(stringResource(R.string.remove_title, device.name)) },
            text = { Text(stringResource(R.string.remove_text)) },
            confirmButton = {
                TextButton({
                    engine.removeDevice(device)
                    removing = null
                }) { Text(stringResource(R.string.remove), color = Q.Danger) }
            },
            dismissButton = { TextButton({ removing = null }) { Text(stringResource(R.string.cancel)) } },
        )
    }
    takingOver?.let { device ->
        TakeOverDialog(device.controlledBy, { takingOver = null }) {
            engine.connect(device, true, filesOnly = takingOverFiles)
        }
    }
}

/** "Taking control will disconnect {controller}. Do you want to continue?" with Take Control and Cancel. */
@Composable
fun TakeOverDialog(controller: String, onCancel: () -> Unit, onTakeOver: () -> Unit) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(stringResource(R.string.take_control)) },
        text = { Text(stringResource(R.string.take_over_text, controller)) },
        confirmButton = {
            TextButton({
                onCancel()
                onTakeOver()
            }, Modifier.testTag("take_control")) { Text(stringResource(R.string.take_control), color = Q.Accent) }
        },
        dismissButton = { TextButton(onCancel) { Text(stringResource(R.string.cancel)) } },
    )
}

@Composable
fun DeviceCard(
    device: Device,
    onConnect: () -> Unit,
    onWake: () -> Unit,
    onRemove: () -> Unit,
    onEndControl: () -> Unit,
    onFiles: () -> Unit = {},
    onRename: () -> Unit = {},
) {
    var more by remember { mutableStateOf(false) }
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Brush.verticalGradient(listOf(Q.HeroTop, Q.HeroBottom)))
            .padding(16.dp)
            .testTag("device:${device.name}"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(
                Modifier.size(10.dp).clip(CircleShape)
                    .background(if (device.online) Q.Online else Q.Offline),
            )
            Spacer(Modifier.width(8.dp))
            Text(
                device.name, color = androidx.compose.ui.graphics.Color.White, fontSize = 18.sp,
                fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
            )
            Box {
                Text(
                    "⋯", color = Q.HeroMuted, fontSize = 22.sp,
                    modifier = Modifier.clickable { more = true }.padding(horizontal = 8.dp),
                )
                DropdownMenu(more, { more = false }) {
                    // Files only, without the desktop (the picture is not shown).
                    if (device.online && device.controllable) {
                        DropdownMenuItem({ Text(stringResource(R.string.files_only)) }, {
                            more = false
                            onFiles()
                        }, Modifier.testTag("files_only:${device.name}"))
                    }
                    DropdownMenuItem({ Text(stringResource(R.string.rename)) }, {
                        more = false
                        onRename()
                    }, Modifier.testTag("rename:${device.name}"))
                    DropdownMenuItem({ Text(stringResource(R.string.remove_from_account)) }, {
                        more = false
                        onRemove()
                    })
                }
            }
        }
        Spacer(Modifier.height(4.dp))
        Text(
            stringResource(if (device.online) R.string.online else R.string.offline),
            color = Q.HeroMuted, fontSize = 13.sp,
        )
        if (device.controlledBy.isNotEmpty()) {
            // The being-controlled banner: who controls it, and Disconnect.
            Spacer(Modifier.height(10.dp))
            Row(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .background(Q.BannerBack)
                    .padding(horizontal = 12.dp, vertical = 8.dp)
                    .testTag("controlled:${device.name}"),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(
                        stringResource(R.string.being_controlled), color = Q.Accent, fontSize = 14.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        stringResource(R.string.controlled_by, device.controlledBy), color = Q.Text, fontSize = 13.sp,
                        maxLines = 2, overflow = TextOverflow.Ellipsis,
                    )
                }
                TextButton(onEndControl, Modifier.testTag("end_control:${device.name}")) {
                    Text(stringResource(R.string.disconnect), color = Q.Accent, fontSize = 13.sp)
                }
            }
        }
        Spacer(Modifier.height(14.dp))
        if (device.online) {
            GoldButton(
                stringResource(R.string.connect), Modifier.fillMaxWidth().testTag("connect:${device.name}"),
                enabled = device.controllable, onClick = onConnect,
            )
        } else {
            // Offline: woken up through another device of the account on its network (Wake-on-LAN).
            var asked by remember { mutableStateOf(false) }
            GoldButton(
                stringResource(if (asked) R.string.wake_sent else R.string.wake_up),
                Modifier.fillMaxWidth().testTag("wake:${device.name}"), enabled = !asked,
            ) {
                asked = true
                onWake()
            }
        }
    }
}

/** Help someone: the help ID and code the other PC shows. */
@Composable
fun HelpCard(engine: Engine) {
    val helping by engine.helping.collectAsState()
    HelpCard(helping, engine::help)
}

@Composable
internal fun HelpCard(helping: Boolean, connect: (String, String) -> Unit) {
    var id by rememberSaveable { mutableStateOf("") }
    var code by rememberSaveable { mutableStateOf("") }

    fun edit(value: String, editingId: Boolean) {
        val pair = if (':' in value || '：' in value) Core.parseInvitation(value) else null
        if (pair != null) {
            id = pair.substringBefore('/')
            code = pair.substringAfter('/')
        } else if (editingId) {
            id = value
        } else {
            code = value
        }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Q.Card)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(stringResource(R.string.help_someone), color = Q.Text, fontSize = 17.sp, fontWeight = FontWeight.Bold)
        Text(stringResource(R.string.help_hint), color = Q.Secondary, fontSize = 13.sp)
        OutlinedTextField(
            id, { edit(it, true) }, Modifier.fillMaxWidth().testTag("help_id"),
            label = { Text(stringResource(R.string.help_id)) }, singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        )
        OutlinedTextField(
            code, { edit(it, false) }, Modifier.fillMaxWidth().testTag("help_code"),
            label = { Text(stringResource(R.string.help_code)) }, singleLine = true,
        )
        GoldButton(
            stringResource(if (helping) R.string.help_waiting else R.string.connect),
            Modifier.fillMaxWidth().testTag("help_connect"), enabled = !helping && id.isNotBlank(),
        ) { connect(id, code) }
    }
}

/**
 * How the phone may turn during a session, chosen in the session's tools and kept for the next one: as the phone's
 * own setting (auto-rotate on or off), or held in landscape or portrait whichever way the phone is held. The PC's
 * picture does not depend on it: the PC sends its screen as it is, and the phone fits it.
 */
enum class Turning(val key: String, val label: Int, val requested: Int) {
    Auto("auto", R.string.turn_auto, ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED),
    Landscape("landscape", R.string.turn_landscape, ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE),
    Portrait("portrait", R.string.turn_portrait, ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT),
    ;

    companion object {
        private const val PREFS = "session"
        private const val KEY = "turning"

        fun load(context: Context): Turning {
            val key = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null)
            return entries.firstOrNull { it.key == key } ?: Auto
        }

        fun save(context: Context, turning: Turning) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, turning.key).apply()
        }
    }
}

@Composable
fun SessionScreen(engine: Engine, device: Device, onLeave: () -> Unit) {
    val state by engine.session.collectAsState()
    androidx.compose.runtime.DisposableEffect(Unit) { onDispose { onLeave() } }
    // Start signaling on the tap. Give the lightweight screen a frame before
    // constructing the SurfaceView, renderer, controller and audio threads.
    var preparePlayback by remember(device.id) { mutableStateOf(false) }
    LaunchedEffect(device.id) {
        androidx.compose.runtime.withFrameNanos { preparePlayback = true }
    }
    if (!preparePlayback && state.stage == "connecting" && !state.passwordNeeded) {
        BackHandler { engine.disconnect() }
        ConnectionStage(engine, device, state, engine.filesOnly)
        return
    }
    SessionPlayback(engine, device, state)
}

@Composable
private fun ConnectionStage(engine: Engine, device: Device, state: SessionState, filesOnly: Boolean) {
    Box(
        Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Color.Black)
            .pointerInput(Unit) {
                // Do not forward taps on the connection screen to the remote PC.
                awaitPointerEventScope { while (true) awaitPointerEvent() }
            }.safeDrawingPadding(),
    ) {
        Column(
            Modifier.align(Alignment.Center).padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            val stopped = state.stage == "failed" || state.stage == "busy"
            if (!stopped) CircularProgressIndicator(color = Q.Gold)
            Spacer(Modifier.height(12.dp))
            Text(
                when (state.stage) {
                    "failed" -> if (state.noRelay) {
                        stringResource(R.string.no_relay_failed)
                    } else {
                        stringResource(R.string.session_failed, state.message)
                    }
                    "busy" -> if (state.controller.isEmpty()) {
                        stringResource(R.string.busy_helper, device.name)
                    } else {
                        stringResource(R.string.busy_controller, state.controller, device.name)
                    }
                    "connected" -> stringResource(R.string.session_waiting)
                    else -> stringResource(R.string.session_connecting, device.name)
                },
                color = Q.NightText, fontSize = 15.sp, modifier = Modifier.testTag("stage"),
            )
            // Another device of the account has it: asked whether to take control (Cancel: it keeps it).
            if (state.stage == "busy" && state.mayTakeOver) {
                TakeOverDialog(state.controller, { engine.disconnect() }) {
                    engine.connect(device, true, filesOnly = filesOnly)
                }
            }
            if (stopped) {
                // "Always through a relay server" and no relay could carry it: the direct way, this once, at the
                // person's click (the switch stays on for the next sessions).
                if (state.stage == "failed" && state.noRelay) {
                    Spacer(Modifier.height(12.dp))
                    GoldButton(stringResource(R.string.connect_direct_once), Modifier.testTag("direct_once")) {
                        engine.connect(device, directOnce = true, filesOnly = filesOnly)
                    }
                }
                Spacer(Modifier.height(12.dp))
                GoldButton(stringResource(R.string.back)) { engine.disconnect() }
            } else {
                TextButton({ engine.disconnect() }, Modifier.testTag("cancel_connect")) {
                    Text(stringResource(R.string.cancel), color = Q.Gold)
                }
            }
        }
    }
}

@Composable
private fun SessionPlayback(engine: Engine, device: Device, state: SessionState) {
    val context = androidx.compose.ui.platform.LocalContext.current
    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose { (context as? Activity)?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED }
    }
    var view by remember { mutableStateOf<SessionView?>(null) }
    val choices = remember { SessionChoices(context, device.id) }
    // Opened for files only (Engine.filesOnly): no picture, the files screen, and leaving it ends the session.
    val filesOnly = remember { engine.filesOnly }
    var password by remember { mutableStateOf("") }
    val audio = remember { AudioPlayer(engine.handle) }
    val actions = remember { SessionActions(engine, choices, audio, context) { view } }
    // Held as chosen while the session is open; the device list turns as the phone's own setting says again.
    androidx.compose.runtime.LaunchedEffect(choices.turning) {
        (context as? Activity)?.requestedOrientation = choices.turning.requested
    }
    var panel by remember { mutableStateOf(false) }
    var page by remember { mutableStateOf(ControlPage.Main) }
    var guide by remember { mutableStateOf(false) }
    // The file transfer screen, over the picture.
    var files by rememberSaveable { mutableStateOf(filesOnly) }
    // When the picture first came (for the Network page's time connected).
    var connectedAt by remember { mutableStateOf(0L) }
    androidx.compose.runtime.LaunchedEffect(state.stage) {
        if (state.stage == "picture" && connectedAt == 0L) {
            connectedAt = System.currentTimeMillis()
            if (filesOnly) {
                // No picture and no sound from the PC while only files are moved.
                engine.pause(true, false)
            } else {
                // The picture's choices kept from the last sessions go to the PC now.
                actions.sendKept()
                // The gestures, once: the first session with a picture.
                if (!choices.guideSeen) guide = true
            }
        }
    }
    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose {
            audio.stop()
            actions.left()
        }
    }
    // The app leaving the phone's screen (another app, the home screen, the screen off) pauses the session: the PC
    // makes no pictures and sends no sound until the app is back; then a keyframe at once.
    androidx.compose.runtime.DisposableEffect(Unit) {
        val lifecycle = (context as? androidx.activity.ComponentActivity)?.lifecycle
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            when (event) {
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> engine.pause(true, choices.phoneSound)
                androidx.lifecycle.Lifecycle.Event.ON_START -> if (!filesOnly) engine.pause(false, choices.phoneSound)
                else -> {}
            }
        }
        lifecycle?.addObserver(observer)
        onDispose { lifecycle?.removeObserver(observer) }
    }
    // Wi-Fi out of power save while the session is in front ([WifiLatency]): its packets come as they are sent, not in
    // bursts. Let go when the app leaves the screen and when the session ends.
    androidx.compose.runtime.DisposableEffect(Unit) {
        val wifi = WifiLatency(context)
        val lifecycle = (context as? androidx.activity.ComponentActivity)?.lifecycle
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            when (event) {
                androidx.lifecycle.Lifecycle.Event.ON_START -> wifi.hold(true)
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> wifi.hold(false)
                else -> {}
            }
        }
        // Told ON_START at once when the app is in front already.
        lifecycle?.addObserver(observer)
        onDispose {
            lifecycle?.removeObserver(observer)
            wifi.hold(false)
        }
    }
    // Back in the app during a session: the phone's clipboard to the PC when new (Android lets an app read it only
    // while it has the focus).
    val focused = androidx.compose.ui.platform.LocalWindowInfo.current.isWindowFocused
    androidx.compose.runtime.LaunchedEffect(focused, state.stage) {
        if (focused && state.stage == "picture" && engine.clipboardOnFocus()) {
            android.widget.Toast.makeText(context, R.string.clipboard_sent, android.widget.Toast.LENGTH_SHORT).show()
        }
    }
    // The phone's bars hidden for the whole session ([SessionBars]), again each time the app has the focus back (after a
    // dialog, the notification shade, another app); shown again on leaving it.
    androidx.compose.runtime.LaunchedEffect(focused) {
        if (focused) (context as? Activity)?.window?.let { SessionBars.hide(it) }
    }
    androidx.compose.runtime.DisposableEffect(Unit) {
        val stopKeeping = (context as? Activity)?.window?.let { SessionBars.keepHidden(it) }
        onDispose {
            stopKeeping?.invoke()
            (context as? Activity)?.window?.let { SessionBars.show(it) }
        }
    }
    // Mobile data: said when the picture comes on it (again after it was on Wi-Fi in between: with Wi-Fi and mobile data
    // both up the session moves there when Wi-Fi stops), and asked once when the picture uses a lot of it. The network
    // the session is on, as its path says; the phone's default network until a path is known.
    val defaultMetered by engine.metered.collectAsState()
    val metered = state.pathMetered ?: defaultMetered
    val figures by engine.figures.collectAsState()
    var dataTold by remember { mutableStateOf(false) }
    var highSince by remember { mutableStateOf(0L) }
    // When it was last asked (OK: again after HIGH_DATA_AGAIN_MS), and "not again this session".
    var highAskedAt by remember { mutableStateOf(0L) }
    var highNever by remember { mutableStateOf(false) }
    var highDialog by remember { mutableStateOf(false) }
    androidx.compose.runtime.LaunchedEffect(metered, state.stage) {
        if (!metered) {
            dataTold = false
        } else if (state.stage == "picture" && !dataTold) {
            dataTold = true
            android.widget.Toast.makeText(context, R.string.mobile_data_toast, android.widget.Toast.LENGTH_LONG).show()
        }
    }
    androidx.compose.runtime.LaunchedEffect(figures) {
        val now = System.currentTimeMillis()
        val mayAsk = !highNever && !highDialog && (highAskedAt == 0L || now - highAskedAt >= HIGH_DATA_AGAIN_MS)
        if (metered && mayAsk && figures.mbps >= HIGH_DATA_MBPS) {
            if (highSince == 0L) {
                highSince = now
            } else if (now - highSince >= HIGH_DATA_MS) {
                highAskedAt = now
                highDialog = true
            }
        } else {
            highSince = 0L
        }
    }
    val pointer by engine.pointer.collectAsState()
    val inputKinds by engine.inputKinds.collectAsState()
    val pointerVisible by engine.pointerVisible.collectAsState()
    // The small window: its shape follows the picture, and it opens by itself on leaving the app when chosen.
    val small by SmallWindow.shown.collectAsState()
    val routePad = focused && state.stage == "picture" && !files && !guide && !small &&
        (!panel || page == ControlPage.Controllers)
    androidx.compose.runtime.DisposableEffect(view, routePad) {
        val activity = context as? MainActivity
        val controllers = view?.controllers
        controllers?.active = routePad
        activity?.sessionControllers = if (routePad) controllers else null
        onDispose {
            activity?.sessionControllers = null
            controllers?.active = false
        }
    }
    androidx.compose.runtime.LaunchedEffect(choices.smallWindowAuto, state.stage) {
        // Files only: no picture for a small window.
        SmallWindow.auto = choices.smallWindowAuto && state.stage == "picture" && !filesOnly
        view?.let { v ->
            if (v.pictureWidth > 0 && v.pictureHeight > 0) {
                SmallWindow.aspect = android.util.Rational(v.pictureWidth, v.pictureHeight)
            }
        }
        if (Build.VERSION.SDK_INT >= 31) {
            try {
                (context as? Activity)?.setPictureInPictureParams(SmallWindow.params())
            } catch (_: Exception) {
            }
        }
    }
    androidx.compose.runtime.DisposableEffect(Unit) {
        onDispose {
            SmallWindow.auto = false
            if (Build.VERSION.SDK_INT >= 31) {
                try {
                    (context as? Activity)?.setPictureInPictureParams(SmallWindow.params())
                } catch (_: Exception) {
                }
            }
        }
    }
    val landscape = LocalConfiguration.current.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE
    // Back: the guide away, a page back to the control center's main page, the control center closed or opened.
    // How much of the screen's bottom the keyboard panel covers (pixels): the picture may move up above it.
    var covered by remember { mutableStateOf(0) }
    BackHandler {
        when {
            state.stage != "picture" -> engine.disconnect()
            guide -> {
                guide = false
                choices.guideDone()
            }
            panel && page != ControlPage.Main -> page = ControlPage.Main
            choices.keyboard && !panel -> actions.keyboard(false)
            else -> panel = !panel
        }
    }
    Box(Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Color.Black)) {
        androidx.compose.ui.viewinterop.AndroidView(
            factory = { context ->
                SessionView(context, engine).also {
                    view = it
                    // A keyboard attached to the phone typed on: the phone's own keyboard was put away.
                    it.onKeyboardTyped = { choices.keyboard = false }
                    // Zoomed or moved by the fingers: kept for the next session with this PC.
                    it.onZoomed = { zoom, cx, cy -> choices.zoomed(zoom, cx, cy) }
                }
            },
            modifier = Modifier.fillMaxSize().testTag("picture"),
            update = {
                it.mode = choices.mode
                it.viewOnly = choices.viewOnly
                it.keyboardBackAsEsc = choices.keyboardBackAsEsc
                it.keyboardActive = state.stage == "picture" && !choices.viewOnly && !state.passwordNeeded &&
                    !panel && !files && !guide && !small
                it.tabletTouch = choices.mode == SessionView.Mode.Touch && choices.tabletTouch && inputKinds.touch
                it.virtualMouse = choices.mode == SessionView.Mode.Touch && choices.virtualMouse && !choices.viewOnly
                it.controllers.limit = inputKinds.gamepads
                it.smartMouse = choices.gameMouse
                it.sensitivity = choices.sensitivity
                it.frameRate = choices.fps
                it.coveredBottom = covered
                if (it.remotePointer != pointer) it.remotePointer = pointer
                if (it.pointerHidden == pointerVisible) it.pointerHidden = !pointerVisible
            },
        )
        if (state.stage != "picture") {
            ConnectionStage(engine, device, state, filesOnly)
        }
        val pcNotice by engine.pcNotice.collectAsState()
        PcNoticeCard(pcNotice, small, Modifier.align(Alignment.TopCenter))
        if (choices.showFigures && state.stage == "picture" && !small) {
            FiguresOnPicture(engine, Modifier.align(Alignment.TopStart))
        }
        if (panel && !small) {
            // A tap on the picture beside the control center closes it.
            Box(
                Modifier
                    .fillMaxSize()
                    .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null) {
                        panel = false
                    },
            )
            ControlCenter(
                landscape = landscape,
                page = page,
                onPage = { page = it },
                onGuide = {
                    panel = false
                    guide = true
                },
                onFiles = {
                    panel = false
                    files = true
                },
                engine = engine,
                device = device,
                connectedAt = connectedAt,
                choices = choices,
                actions = actions,
                modifier = Modifier.align(if (landscape) Alignment.CenterEnd else Alignment.BottomCenter),
            )
        }
        // Over the picture, not while the control center, the files or a small window cover it: in mouse pointer mode
        // the mouse's buttons and wheel; in screen touch mode the virtual mouse.
        val over = !choices.viewOnly && !small && !panel && !files && !choices.keyboard && state.stage == "picture"
        if (over && choices.mode == SessionView.Mode.Mouse && choices.mouseButtons) {
            androidx.compose.runtime.key(landscape) { MouseButtons(engine, choices.viewOnly, landscape) }
        }
        if (over && choices.mode == SessionView.Mode.Touch && choices.virtualMouse) {
            androidx.compose.runtime.key(landscape) { VirtualMouse(engine, { view }, choices.viewOnly, landscape) }
        }
        // The keyboard panel (the rail's keyboard button), under the rail, above the picture.
        if (choices.keyboard && !small && !files && state.stage == "picture") {
            KeyboardPanel(landscape, !choices.railHidden, choices, actions) { covered = it }
        }
        if (!small && state.stage == "picture") QuickRail(
            landscape = landscape,
            choices = choices,
            panelOpen = panel,
            onControls = {
                panel = !panel
                page = ControlPage.Main
                // The control center takes the screen's bottom (portrait) or side: the keyboard panel goes.
                if (panel) actions.keyboard(false)
            },
            actions = actions,
            modifier = Modifier.align(if (landscape) Alignment.CenterEnd else Alignment.BottomCenter),
        )
        if (guide) {
            GestureGuide {
                guide = false
                choices.guideDone()
            }
        }
        if (files && !small && state.stage == "picture") {
            FilesScreen(engine, device) {
                when {
                    !filesOnly -> files = false
                    // Leaving would stop them: they go on, and the session with them.
                    engine.transfers.value.any { !it.finished } -> android.widget.Toast.makeText(
                        context, R.string.files_still_going, android.widget.Toast.LENGTH_LONG,
                    ).show()
                    else -> engine.disconnect()
                }
            }
        }
    }
    if (highDialog) {
        val perMinute = (figures.mbps * 60 / 8).toInt()
        AlertDialog(
            onDismissRequest = { highDialog = false },
            title = { Text(stringResource(R.string.high_data_title)) },
            text = { Text(stringResource(R.string.high_data_text, figures.mbps, perMinute)) },
            confirmButton = {
                TextButton({
                    highDialog = false
                    panel = true
                    page = ControlPage.Display
                }) { Text(stringResource(R.string.high_data_adjust)) }
            },
            dismissButton = {
                Row {
                    TextButton({
                        highDialog = false
                        highNever = true
                    }) { Text(stringResource(R.string.high_data_never)) }
                    TextButton({ highDialog = false }) { Text(stringResource(R.string.high_data_ok)) }
                }
            },
            modifier = Modifier.testTag("high_data_dialog"),
        )
    }
    if (state.passwordNeeded) {
        AlertDialog(
            onDismissRequest = {},
            title = { Text(stringResource(R.string.pc_password_title)) },
            text = {
                Column {
                    Text(
                        stringResource(
                            if (state.passwordReason == "SignedOut") R.string.pc_password_signed_out
                            else R.string.pc_password_text,
                        ),
                    )
                    OutlinedTextField(
                        password, { password = it }, singleLine = true,
                        visualTransformation = PasswordVisualTransformation(),
                        modifier = Modifier.testTag("pc_password"),
                    )
                    if (state.passwordWrong) {
                        Text(
                            LocalContext.current.resources.getQuantityString(
                                R.plurals.pc_password_wrong, state.passwordTries, state.passwordTries,
                            ),
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("pc_password_wrong"),
                        )
                    }
                }
            },
            confirmButton = {
                TextButton({
                    engine.password(password)
                    password = ""
                }, enabled = state.passwordTries > 0) { Text(stringResource(R.string.pc_password_verify)) }
            },
            dismissButton = { TextButton({ engine.disconnect() }) { Text(stringResource(R.string.disconnect)) } },
        )
    }
}

/**
 * The session's small window (Android's picture in picture), the picture kept over other apps: [shown] while in it
 * (the session's tools hide), [auto] when it opens by itself on leaving the app, [aspect] the picture's shape.
 */
object SmallWindow {
    val shown = kotlinx.coroutines.flow.MutableStateFlow(false)
    @Volatile var auto = false
    @Volatile var aspect = android.util.Rational(16, 9)

    /** The window's parameters: the picture's shape (within what Android allows) and whether it opens by itself. */
    fun params(): android.app.PictureInPictureParams {
        val ratio = aspect.toFloat().coerceIn(0.42f, 2.38f)
        val shape = if (ratio == aspect.toFloat()) aspect else android.util.Rational((ratio * 1000).toInt(), 1000)
        val builder = android.app.PictureInPictureParams.Builder().setAspectRatio(shape)
        if (Build.VERSION.SDK_INT >= 31) builder.setAutoEnterEnabled(auto).setSeamlessResizeEnabled(true)
        return builder.build()
    }
}

/** The session's picture into the small window now; false when the phone does not allow it. */
fun enterSmallWindow(activity: Activity): Boolean = try {
    activity.enterPictureInPictureMode(SmallWindow.params())
} catch (_: Exception) {
    false
}

/** The share of the screen's height the session tools may cover at most. */
/**
 * A notice from the PC over the top of the picture, whole (a toast would cut it to two lines): why its sound does not
 * come and what to do, its speakers muted and the like. It stays 10 s, or until tapped; a new one shows again.
 */
@Composable
fun PcNoticeCard(notice: Note?, small: Boolean, modifier: Modifier = Modifier) {
    var shown by remember { mutableStateOf<Note?>(null) }
    androidx.compose.runtime.LaunchedEffect(notice) {
        if (notice != null) {
            shown = notice
            kotlinx.coroutines.delay(10_000)
            if (shown == notice) shown = null
        }
    }
    val current = shown ?: return
    if (small) return
    Box(
        modifier
            .safeDrawingPadding()
            .padding(top = 12.dp, start = 16.dp, end = 16.dp)
            .widthIn(max = 520.dp)
            .clip(androidx.compose.foundation.shape.RoundedCornerShape(12.dp))
            .background(Q.Night.copy(alpha = 0.92f))
            .clickable { shown = null }
            .padding(horizontal = 14.dp, vertical = 10.dp)
            .testTag("pc_notice"),
    ) {
        Text(current.text, color = Q.NightText, fontSize = 14.sp)
    }
}

/**
 * The phone's status and navigation bars during a session. Shown, the status bar takes every touch on its strip: in
 * landscape the picture reaches the screen's top edge, so a finger dragging a PC window's title bar there pulled down
 * the notification shade instead and the window stayed put. Hidden as games hide them (immersive, the bars coming back
 * only for a moment), a swipe from an edge stays with the app: the PC gets the whole drag while the system shows the
 * bars over the picture for a few seconds; a second swipe while they are shown opens the shade (or goes home) as usual.
 */
object SessionBars {
    fun hide(window: android.view.Window) {
        val bars = androidx.core.view.WindowCompat.getInsetsController(window, window.decorView)
        bars.systemBarsBehavior = androidx.core.view.WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        bars.hide(androidx.core.view.WindowInsetsCompat.Type.systemBars())
    }

    /**
     * Hidden again whenever the system shows the status bar for good while the window has the focus (after the
     * notification shade or a system dialog, when the focus alone did not bring them back): a swipe's bars for a
     * moment are not reported as shown, so they come and go as the system has them.
     *
     * Also looked at again 0.3, 1 and 2.5 s after the window gets the focus back: on Android 12 (CI run 59) the hide
     * asked for as the notification shade closed was not applied (the shade still had the bars then), the status bar
     * stayed over the picture's top edge with nothing changing that would report it, and asking to hide again did
     * nothing, since the app had asked for hidden already; so it is asked anew, shown then hidden, which the system
     * takes as a change. Returns the undo.
     */
    @Suppress("DEPRECATION")
    fun keepHidden(window: android.view.Window): () -> Unit {
        val decor = window.decorView
        val again = android.view.ViewTreeObserver.OnWindowFocusChangeListener { focused ->
            if (focused) {
                for (delay in longArrayOf(300, 1000, 2500)) {
                    decor.postDelayed({ if (decor.hasWindowFocus() && !statusHidden(window)) hideAnew(window) }, delay)
                }
            }
        }
        decor.viewTreeObserver.addOnWindowFocusChangeListener(again)
        val stopAgain = { decor.viewTreeObserver.removeOnWindowFocusChangeListener(again) }
        if (Build.VERSION.SDK_INT >= 30) {
            decor.setOnApplyWindowInsetsListener { view, insets ->
                if (insets.isVisible(android.view.WindowInsets.Type.statusBars()) && view.hasWindowFocus()) {
                    view.post { hide(window) }
                }
                view.onApplyWindowInsets(insets)
            }
            return {
                decor.setOnApplyWindowInsetsListener(null)
                stopAgain()
            }
        }
        decor.setOnSystemUiVisibilityChangeListener { flags ->
            if (flags and android.view.View.SYSTEM_UI_FLAG_FULLSCREEN == 0 && decor.hasWindowFocus()) {
                decor.post { hide(window) }
            }
        }
        return {
            decor.setOnSystemUiVisibilityChangeListener(null)
            stopAgain()
        }
    }

    /** Hidden, asked anew: shown first (they are, on the screen) so that the hide is a change the system applies. */
    private fun hideAnew(window: android.view.Window) {
        androidx.core.view.WindowCompat.getInsetsController(window, window.decorView)
            .show(androidx.core.view.WindowInsetsCompat.Type.statusBars())
        window.decorView.post { hide(window) }
    }

    fun show(window: android.view.Window) {
        androidx.core.view.WindowCompat.getInsetsController(window, window.decorView)
            .show(androidx.core.view.WindowInsetsCompat.Type.systemBars())
    }

    /** Whether the status bar is hidden now (the session's way), for the tests. */
    @Suppress("DEPRECATION")
    fun statusHidden(window: android.view.Window): Boolean = if (Build.VERSION.SDK_INT >= 30) {
        window.decorView.rootWindowInsets?.isVisible(android.view.WindowInsets.Type.statusBars()) == false
    } else {
        window.decorView.systemUiVisibility and android.view.View.SYSTEM_UI_FLAG_FULLSCREEN != 0
    }
}

const val TOOLS_MAX_SHARE = 0.6f

/** On mobile data, a picture this many Mbit/s for [HIGH_DATA_MS] asks whether to lower the quality (once a session). */
const val HIGH_DATA_MBPS = 8.0
const val HIGH_DATA_MS = 5_000L
const val HIGH_DATA_AGAIN_MS = 10 * 60_000L
