package com.agentdroid.mobile.ui

import android.Manifest
import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.speech.RecognizerIntent
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import com.agentdroid.mobile.agent.AgentProvider
import com.agentdroid.mobile.agent.LiveAgentEngine
import com.agentdroid.mobile.bridge.BridgeForegroundService
import com.agentdroid.mobile.bridge.BridgeState
import com.agentdroid.mobile.bridge.ConnectionMode
import com.agentdroid.mobile.bridge.LiveStreamService
import com.agentdroid.mobile.kernel.AgentAccessibilityService
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.sin

// Ding Dang / Oura Color Palette
private val BgGradientTop = Color(0x38ADD0FF)    // Faded #ADD0FF top glow over black
private val BgCanvas = Color(0xFF000000)
private val CardSurface = Color(0xFF111216)     // --surface-card
private val CardActive = Color(0xFF1A1B22)      // --surface-card-selected
private val InnerCodeBg = Color(0xFF15161C)     // --surface-input
private val AccentBlue = Color(0xFFADD0FF)      // Initial app icon blue shade
private val BtnPrimaryBg = Color(0xFFF4F1EC)    // --btn-primary-bg
private val BtnPrimaryText = Color(0xFF0E1014)  // --btn-primary-text
private val TextPrimary = Color(0xFFF4F1EC)     // --text-primary
private val TextMuted = Color(0xFF9AA0AC)       // --text-secondary
private val TextSubtle = Color(0xFF6B7280)      // --text-muted
private val DividerColor = Color(0x14FFFFFF)    // --border-divider rgba(255,255,255,0.08)

class MainActivity : ComponentActivity() {
    private val requestNotifPermission = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

    private val requestScreenCapture = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { res ->
        if (res.resultCode == Activity.RESULT_OK && res.data != null) {
            val svcIntent = Intent(this, LiveStreamService::class.java).apply {
                action = LiveStreamService.ACTION_START
                putExtra(LiveStreamService.EXTRA_RESULT_CODE, res.resultCode)
                putExtra(LiveStreamService.EXTRA_RESULT_DATA, res.data)
            }
            ContextCompat.startForegroundService(this, svcIntent)
        } else {
            BridgeState.setLiveStream(false)
        }
    }

    private var onVoiceResult: ((String) -> Unit)? = null
    private val requestVoiceInput = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { res ->
        if (res.resultCode == Activity.RESULT_OK) {
            val spoken = res.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull().orEmpty()
            if (spoken.isNotBlank()) {
                onVoiceResult?.invoke(spoken)
            }
        }
    }

    fun launchLiveStreamPrompt() {
        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        requestScreenCapture.launch(mpm.createScreenCaptureIntent())
    }

    fun stopLiveStream() {
        val svcIntent = Intent(this, LiveStreamService::class.java).apply {
            action = LiveStreamService.ACTION_STOP
        }
        startService(svcIntent)
    }

    fun launchVoicePrompt(onResult: (String) -> Unit) {
        onVoiceResult = onResult
        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            putExtra(RecognizerIntent.EXTRA_PROMPT, "Talk to Octodroid…")
        }
        runCatching { requestVoiceInput.launch(intent) }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        window.statusBarColor = android.graphics.Color.TRANSPARENT
        @Suppress("DEPRECATION")
        window.navigationBarColor = android.graphics.Color.TRANSPARENT
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestNotifPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        setContent {
            val scheme = darkColorScheme(
                primary = AccentBlue,
                onPrimary = Color.Black,
                background = BgCanvas,
                surface = CardSurface,
                onBackground = TextPrimary,
                onSurface = TextPrimary,
            )
            MaterialTheme(colorScheme = scheme) {
                Surface(modifier = Modifier.fillMaxSize(), color = BgCanvas) {
                    OctodroidScreen()
                }
            }
        }
    }
}

private fun isAccessibilityEnabled(context: Context): Boolean {
    if (AgentAccessibilityService.instance != null) return true
    val expected = ComponentName(context, AgentAccessibilityService::class.java).flattenToString()
    val enabled = Settings.Secure.getString(
        context.contentResolver,
        Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
    ) ?: return false
    return enabled.split(':').any { it.equals(expected, ignoreCase = true) }
}

private fun startBridge(context: Context, mode: ConnectionMode) {
    val intent = Intent(context, BridgeForegroundService::class.java).apply {
        action = BridgeForegroundService.ACTION_START
        putExtra(BridgeForegroundService.EXTRA_MODE, mode.name)
    }
    ContextCompat.startForegroundService(context, intent)
}

private fun stopBridge(context: Context) {
    val intent = Intent(context, BridgeForegroundService::class.java).apply {
        action = BridgeForegroundService.ACTION_STOP
    }
    context.startService(intent)
}

@Composable
fun OctodroidScreen() {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val clipboard = LocalClipboardManager.current
    val bridge by BridgeState.state.collectAsState()
    val agentState by LiveAgentEngine.state.collectAsState()
    var selectedTab by remember { mutableStateOf(0) }

    LaunchedEffect(Unit) {
        LiveAgentEngine.loadConfig(context)
    }

    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var serviceConnected by remember { mutableStateOf(isAccessibilityEnabled(context)) }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var copiedMsg by remember(bridge.url, bridge.mode) { mutableStateOf(false) }

    // Black splash screen + animated octopus intro
    var showSplash by remember { mutableStateOf(true) }
    var introPlaying by remember { mutableStateOf(true) }
    LaunchedEffect(Unit) {
        delay(650L)
        showSplash = false
        delay(1200L)
        introPlaying = false
    }

    val logoSize by animateDpAsState(
        targetValue = if (showSplash) 88.dp else 66.dp,
        animationSpec = spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessLow),
        label = "logoSize",
    )
    val logoScale by animateFloatAsState(
        targetValue = 1f,
        animationSpec = spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessLow),
        label = "logoScale",
    )

    // Refresh permission states immediately whenever returning from Settings
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                serviceConnected = isAccessibilityEnabled(context)
                ignoringBattery = pm.isIgnoringBatteryOptimizations(context.packageName)
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(serviceConnected) {
        while (!serviceConnected) {
            delay(600L)
            serviceConnected = isAccessibilityEnabled(context)
            ignoringBattery = pm.isIgnoringBatteryOptimizations(context.packageName)
        }
    }

    val isOnline = bridge.running && bridge.started
    val dotColor by animateColorAsState(
        targetValue = if (isOnline) Color(0xFF22C55E) else Color(0xFFEF4444),
        animationSpec = tween(300),
        label = "dotColor",
    )

    if (showSplash) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(BgCanvas),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                modifier = Modifier
                    .size(logoSize)
                    .scale(logoScale)
                    .clip(RoundedCornerShape(24.dp))
                    .background(
                        Brush.verticalGradient(
                            listOf(AccentBlue, Color(0xFFFFFFFF)),
                        ),
                    ),
                contentAlignment = Alignment.Center,
            ) {
                HeaderOctopus(
                    animate = true,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }
        return
    }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(
                Brush.verticalGradient(
                    0.0f to BgGradientTop,
                    0.35f to BgCanvas,
                    1.0f to BgCanvas,
                ),
            )
            .systemBarsPadding(),
        contentPadding = PaddingValues(horizontal = 20.dp, vertical = 20.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // Centered Squircle Animated Octopus Header + Status Pill (borderless)
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp, bottom = 10.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(logoSize)
                        .clip(RoundedCornerShape(18.dp))
                        .background(
                            Brush.verticalGradient(
                                listOf(AccentBlue, Color(0xFFFFFFFF)),
                            ),
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    HeaderOctopus(
                        animate = introPlaying || bridge.running,
                        modifier = Modifier.fillMaxSize(),
                    )
                }

                Surface(
                    shape = CircleShape,
                    color = CardSurface,
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .clip(CircleShape)
                                .background(dotColor),
                        )
                        AnimatedContent(
                            targetState = if (isOnline) "Online · ${bridge.mode.label}" else "Offline",
                            transitionSpec = { fadeIn(tween(200)) togetherWith fadeOut(tween(150)) },
                            label = "statusText",
                        ) { label ->
                            Text(
                                label,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                color = TextPrimary,
                            )
                        }
                    }
                }

                // Bridge | Agent tab pill
                Surface(
                    shape = CircleShape,
                    color = CardSurface,
                ) {
                    Row(
                        modifier = Modifier.padding(4.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        listOf("Bridge", "Live Agent").forEachIndexed { idx, tabLabel ->
                            val selected = selectedTab == idx
                            Surface(
                                shape = CircleShape,
                                color = if (selected) BtnPrimaryBg else Color.Transparent,
                                modifier = Modifier
                                    .clip(CircleShape)
                                    .clickable { selectedTab = idx },
                            ) {
                                Text(
                                    tabLabel,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    color = if (selected) BtnPrimaryText else TextMuted,
                                    modifier = Modifier.padding(horizontal = 18.dp, vertical = 7.dp),
                                )
                            }
                        }
                    }
                }
            }
        }

        if (selectedTab == 1) {
            item {
                LiveAgentTabContent(
                    agentState = agentState,
                    liveStreamActive = bridge.liveStream,
                    onLaunchVoice = {
                        (context as? MainActivity)?.launchVoicePrompt { spoken ->
                            LiveAgentEngine.runGoal(context, spoken)
                        }
                    },
                    onRunGoal = { goal -> LiveAgentEngine.runGoal(context, goal) },
                    onStop = { LiveAgentEngine.stop() },
                    onSaveConfig = { prov, key, model, url ->
                        LiveAgentEngine.saveConfig(context, prov, key, model, url)
                    },
                    onClear = { LiveAgentEngine.clearMessages() },
                )
            }
            return@LazyColumn
        }

        // Ding Dang grouped Permission Card
        item {
            AnimatedVisibility(
                visible = !serviceConnected || !ignoringBattery,
                enter = fadeIn(tween(250)) + expandVertically(),
                exit = fadeOut(tween(200)) + shrinkVertically(),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        "Permissions",
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Normal,
                        color = TextMuted,
                        modifier = Modifier.padding(start = 4.dp),
                    )
                    Surface(
                        shape = RoundedCornerShape(18.dp),
                        color = CardSurface,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(modifier = Modifier.fillMaxWidth()) {
                            if (!serviceConnected) {
                                PermissionRow(
                                    icon = Icons.Rounded.AccessibilityNew,
                                    title = "Accessibility",
                                    subtitle = "View and tap screens",
                                    actionLabel = "Enable",
                                    onAction = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
                                )
                                HorizontalDivider(color = DividerColor)
                                PermissionRow(
                                    icon = Icons.Rounded.Info,
                                    title = "App Info",
                                    subtitle = "Allow restricted settings",
                                    actionLabel = "Open",
                                    onAction = {
                                        context.startActivity(
                                            Intent(
                                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                                Uri.parse("package:${context.packageName}"),
                                            ),
                                        )
                                    },
                                )
                                if (!ignoringBattery) {
                                    HorizontalDivider(color = DividerColor)
                                }
                            }
                            if (!ignoringBattery) {
                                PermissionRow(
                                    icon = Icons.Rounded.BatteryChargingFull,
                                    title = "Optimization",
                                    subtitle = "Stay active in background",
                                    actionLabel = "Allow",
                                    onAction = {
                                        context.startActivity(
                                            Intent(
                                                Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                                                Uri.parse("package:${context.packageName}"),
                                            ),
                                        )
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // Ding Dang grouped Oura-card for the 3 connection modes
        item {
            Text(
                "Connection mode",
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                color = TextMuted,
                modifier = Modifier.padding(start = 4.dp, top = 4.dp),
            )
        }

        item {
            Surface(
                shape = RoundedCornerShape(18.dp),
                color = CardSurface,
                modifier = Modifier
                    .fillMaxWidth()
                    .animateContentSize(
                        animationSpec = spring(
                            dampingRatio = Spring.DampingRatioNoBouncy,
                            stiffness = Spring.StiffnessMediumLow,
                        ),
                    ),
            ) {
                Column(modifier = Modifier.fillMaxWidth()) {
                    ConnectionMode.entries.forEachIndexed { index, mode ->
                        val isActive = bridge.running && bridge.mode == mode
                        ModeToggleRow(
                            mode = mode,
                            active = isActive,
                            started = bridge.started,
                            enabled = serviceConnected,
                            statusNote = if (isActive) bridge.statusNote else "",
                            pairUrl = if (isActive) bridge.url else "",
                            pairToken = if (isActive) bridge.token else "",
                            copied = copiedMsg,
                            onToggle = { turnOn ->
                                if (turnOn) {
                                    startBridge(context, mode)
                                } else {
                                    stopBridge(context)
                                }
                            },
                            onCopy = { cmd ->
                                clipboard.setText(AnnotatedString(cmd))
                                copiedMsg = true
                            },
                            onStartControl = {
                                AgentAccessibilityService.instance?.startIdleControlOverlay()
                            },
                            onStopControl = {
                                AgentAccessibilityService.instance?.hideWorkingOverlay()
                            },
                        )
                        if (index < ConnectionMode.entries.lastIndex) {
                            HorizontalDivider(color = DividerColor)
                        }
                    }
                }
            }
        }

        // Live Stream Mode Card (Skydive-style 0ms screen buffer)
        item {
            Text(
                "Screen feed",
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                color = TextMuted,
                modifier = Modifier.padding(start = 4.dp, top = 4.dp),
            )
        }

        item {
            Surface(
                shape = RoundedCornerShape(18.dp),
                color = if (bridge.liveStream) CardActive else CardSurface,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable(enabled = serviceConnected) {
                            val act = context as? MainActivity ?: return@clickable
                            if (bridge.liveStream) act.stopLiveStream() else act.launchLiveStreamPrompt()
                        }
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(40.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(if (bridge.liveStream) AccentBlue.copy(alpha = 0.16f) else Color(0x14FFFFFF)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            Icons.Rounded.Videocam,
                            contentDescription = "Live Stream",
                            tint = if (bridge.liveStream) AccentBlue else TextPrimary,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "Live Stream",
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = TextPrimary,
                        )
                        Text(
                            if (bridge.liveStream) "0 ms ring buffer + /stream active" else "Zero-cooldown feed for games & Skydive",
                            fontSize = 12.sp,
                            color = TextMuted,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Switch(
                        checked = bridge.liveStream,
                        enabled = serviceConnected,
                        onCheckedChange = { turnOn ->
                            val act = context as? MainActivity ?: return@Switch
                            if (turnOn) act.launchLiveStreamPrompt() else act.stopLiveStream()
                        },
                        colors = SwitchDefaults.colors(
                            checkedThumbColor = Color.Black,
                            checkedTrackColor = AccentBlue,
                            uncheckedThumbColor = TextMuted,
                            uncheckedTrackColor = InnerCodeBg,
                        ),
                    )
                }
            }
        }

        // Activity Section (Ding Dang grouped card)
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 4.dp, top = 6.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Activity",
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Normal,
                    color = TextMuted,
                )
                if (bridge.logs.isNotEmpty()) {
                    Text(
                        "Clear",
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        color = AccentBlue,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .clickable { BridgeState.clearLogs() }
                            .padding(horizontal = 8.dp, vertical = 2.dp),
                    )
                }
            }
        }

        item {
            Surface(
                shape = RoundedCornerShape(18.dp),
                color = CardSurface,
                modifier = Modifier
                    .fillMaxWidth()
                    .animateContentSize(),
            ) {
                if (bridge.logs.isEmpty()) {
                    Text(
                        "No recent actions yet.",
                        fontSize = 13.5.sp,
                        color = TextSubtle,
                        modifier = Modifier.padding(horizontal = 18.dp, vertical = 18.dp),
                    )
                } else {
                    val reversedLogs = bridge.logs.reversed()
                    Column(modifier = Modifier.fillMaxWidth()) {
                        reversedLogs.forEachIndexed { idx, line ->
                            Text(
                                line,
                                fontFamily = FontFamily.Monospace,
                                fontSize = 12.sp,
                                color = TextPrimary,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 18.dp, vertical = 13.dp),
                            )
                            if (idx < reversedLogs.lastIndex) {
                                HorizontalDivider(color = DividerColor)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ModeToggleRow(
    mode: ConnectionMode,
    active: Boolean,
    started: Boolean,
    enabled: Boolean,
    statusNote: String,
    pairUrl: String,
    pairToken: String,
    copied: Boolean,
    onToggle: (Boolean) -> Unit,
    onCopy: (String) -> Unit,
    onStartControl: () -> Unit,
    onStopControl: () -> Unit,
) {
    val bgColor by animateColorAsState(
        targetValue = if (active) CardActive else Color.Transparent,
        animationSpec = tween(250),
        label = "rowBg",
    )
    val avatarBg by animateColorAsState(
        targetValue = if (active) AccentBlue.copy(alpha = 0.16f) else Color(0x14FFFFFF),
        animationSpec = tween(250),
        label = "avatarBg",
    )
    val iconTint by animateColorAsState(
        targetValue = if (active) AccentBlue else TextPrimary,
        animationSpec = tween(250),
        label = "iconTint",
    )

    val (icon, title, subtitle) = when (mode) {
        ConnectionMode.WIFI -> Triple(
            Icons.Rounded.Wifi,
            "Wi-Fi",
            "Local Wi-Fi connection",
        )
        ConnectionMode.PUBLIC -> Triple(
            Icons.Rounded.Public,
            "Public",
            "Public HTTPS link",
        )
        ConnectionMode.USB -> Triple(
            Icons.Rounded.Usb,
            "USB",
            "Direct USB cable",
        )
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(bgColor)
            .padding(horizontal = 18.dp, vertical = 16.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(enabled = enabled) { onToggle(!active) },
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                modifier = Modifier.weight(1f),
            ) {
                Box(
                    modifier = Modifier
                        .size(40.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(avatarBg),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        icon,
                        contentDescription = null,
                        tint = iconTint,
                        modifier = Modifier.size(19.dp),
                    )
                }
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(title, fontWeight = FontWeight.Medium, fontSize = 15.sp, color = TextPrimary, maxLines = 1)
                    Text(
                        subtitle,
                        fontSize = 11.5.sp,
                        color = TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            SleekToggle(
                checked = active,
                enabled = enabled,
                onCheckedChange = onToggle,
            )
        }

        AnimatedVisibility(
            visible = active && (statusNote.isNotBlank() || pairUrl.isNotBlank()),
            enter = fadeIn(tween(220)) + expandVertically(),
            exit = fadeOut(tween(150)) + shrinkVertically(),
        ) {
            Column(
                modifier = Modifier.padding(top = 14.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (statusNote.isNotBlank()) {
                    Text(statusNote, fontSize = 12.5.sp, color = AccentBlue)
                }

                if (pairUrl.isNotBlank()) {
                    val pairCmd = "octodroid pair $pairUrl $pairToken"
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = InnerCodeBg,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            pairCmd,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 11.5.sp,
                            lineHeight = 16.sp,
                            color = TextPrimary,
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                    Button(
                        onClick = { onCopy(pairCmd) },
                        shape = RoundedCornerShape(999.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = InnerCodeBg,
                            contentColor = TextPrimary,
                        ),
                        modifier = Modifier.fillMaxWidth().height(48.dp),
                    ) {
                        Icon(
                            if (copied) Icons.Rounded.Check else Icons.Rounded.ContentCopy,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            if (copied) "Copied to clipboard" else "Copy pair command",
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Button(
                        onClick = if (started) onStopControl else onStartControl,
                        shape = RoundedCornerShape(999.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (started) Color(0xFFEF4444) else BtnPrimaryBg,
                            contentColor = if (started) Color.White else BtnPrimaryText,
                        ),
                        modifier = Modifier.fillMaxWidth().height(48.dp),
                    ) {
                        Icon(
                            if (started) Icons.Rounded.Stop else Icons.Rounded.PlayArrow,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(
                            if (started) "Stop" else "Start",
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SleekToggle(
    checked: Boolean,
    enabled: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    val trackColor by animateColorAsState(
        targetValue = when {
            !enabled -> Color(0x0DFFFFFF)
            checked -> AccentBlue
            else -> Color(0x24FFFFFF)
        },
        animationSpec = tween(220),
        label = "trackColor",
    )
    val thumbColor by animateColorAsState(
        targetValue = when {
            !enabled -> Color(0x40FFFFFF)
            checked -> BtnPrimaryText
            else -> TextPrimary
        },
        animationSpec = tween(220),
        label = "thumbColor",
    )
    val thumbOffset by animateDpAsState(
        targetValue = if (checked) 22.dp else 3.dp,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMedium),
        label = "thumbOffset",
    )

    Box(
        modifier = Modifier
            .width(48.dp)
            .height(28.dp)
            .clip(CircleShape)
            .background(trackColor)
            .clickable(enabled = enabled) { onCheckedChange(!checked) },
        contentAlignment = Alignment.CenterStart,
    ) {
        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .size(22.dp)
                .clip(CircleShape)
                .background(thumbColor),
        )
    }
}

@Composable
private fun PermissionRow(
    icon: ImageVector,
    title: String,
    subtitle: String,
    actionLabel: String,
    onAction: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable { onAction() }
            .padding(horizontal = 18.dp, vertical = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp),
            modifier = Modifier.weight(1f),
        ) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color(0x14FFFFFF)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(icon, contentDescription = null, tint = TextPrimary, modifier = Modifier.size(19.dp))
            }
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, fontSize = 15.sp, fontWeight = FontWeight.Normal, color = TextPrimary, maxLines = 1)
                Text(
                    subtitle,
                    fontSize = 11.5.sp,
                    color = TextMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Text(
            actionLabel,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.Medium,
            color = AccentBlue,
            modifier = Modifier.padding(start = 12.dp),
        )
    }
}

@Composable
private fun HeaderOctopus(
    animate: Boolean,
    modifier: Modifier = Modifier,
) {
    val phase = if (animate) {
        val infiniteTransition = rememberInfiniteTransition(label = "octopusWave")
        val animatedPhase by infiniteTransition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 900, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "phase",
        )
        animatedPhase
    } else {
        0f
    }

    Canvas(modifier = modifier) {
        val sz = minOf(size.width, size.height)
        val pad = sz * 0.20f
        val cell = (sz - pad * 2f) / 11f
        val overlap = 0.75f
        val color = Color(0xFF040404)

        fun px(gx: Float, gy: Float, gw: Float, gh: Float) {
            drawRect(
                color = color,
                topLeft = Offset(pad + gx * cell - overlap, pad + gy * cell - overlap),
                size = Size(gw * cell + overlap * 2f, gh * cell + overlap * 2f),
            )
        }

        fun tentacle(gx: Float, gy: Float, gw: Float, gh: Float) {
            drawRect(
                color = color,
                topLeft = Offset(pad + gx * cell, pad + gy * cell - overlap),
                size = Size(gw * cell, gh * cell + overlap * 2f),
            )
        }

        val waveOuterL = if (animate) (sin(phase.toDouble()) * 0.28).toFloat() else 0f
        val waveInnerL = if (animate) (sin(phase.toDouble() + 0.8) * 0.25).toFloat() else 0f
        val waveInnerR = if (animate) (sin(phase.toDouble() + 1.6) * 0.25).toFloat() else 0f
        val waveOuterR = if (animate) (sin(phase.toDouble() + 2.4) * 0.28).toFloat() else 0f

        // Exact 11x11 Frame 1.svg head & body (0..11, dead-center)
        px(3f, 0f, 5f, 1f)
        px(2f, 1f, 1f, 5f)
        px(8f, 1f, 1f, 5f)
        px(3f, 1f, 5f, 2f)
        px(3f, 3f, 1f, 2f)
        px(5f, 3f, 1f, 2f)
        px(7f, 3f, 1f, 2f)
        px(3f, 5f, 5f, 2f)

        // Exact 11x11 tentacles with full 1-cell horizontal gap and gentle wave (no overlap)
        tentacle(2f, 6.7f, 1f, 2.3f + waveOuterL)
        tentacle(0f, 9.0f + waveOuterL, 2f, 1f)

        tentacle(4f, 6.7f, 1f, 3.3f + waveInnerL)
        tentacle(3f, 10.0f + waveInnerL, 1f, 1f)

        tentacle(6f, 6.7f, 1f, 3.3f + waveInnerR)
        tentacle(7f, 10.0f + waveInnerR, 1f, 1f)

        tentacle(8f, 6.7f, 1f, 2.3f + waveOuterR)
        tentacle(9f, 9.0f + waveOuterR, 2f, 1f)
    }
}

@Composable
private fun LiveAgentTabContent(
    agentState: com.agentdroid.mobile.agent.LiveAgentUiState,
    liveStreamActive: Boolean,
    onLaunchVoice: () -> Unit,
    onRunGoal: (String) -> Unit,
    onStop: () -> Unit,
    onSaveConfig: (AgentProvider, String, String, String) -> Unit,
    onClear: () -> Unit,
) {
    var goalInput by remember { mutableStateOf("") }
    var selectedProvider by remember(agentState.provider) { mutableStateOf(agentState.provider) }
    var apiKeyInput by remember(agentState.apiKey) { mutableStateOf(agentState.apiKey) }
    var modelInput by remember(agentState.model) { mutableStateOf(agentState.model) }
    var baseUrlInput by remember(agentState.baseUrl) { mutableStateOf(agentState.baseUrl) }
    var showKey by remember { mutableStateOf(false) }
    var configExpanded by remember(agentState.apiKey) { mutableStateOf(agentState.apiKey.isBlank()) }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // Skydive-style Talk & Run Card
        Surface(
            shape = RoundedCornerShape(18.dp),
            color = CardSurface,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column {
                        Text(
                            "Live Voice & Screen Agent",
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = TextPrimary,
                        )
                        Text(
                            if (liveStreamActive) "Live Stream + Tier 2 active" else "On-device Octodroid (Tier 1 + Tier 2)",
                            fontSize = 12.sp,
                            color = if (liveStreamActive) AccentBlue else TextMuted,
                        )
                    }
                    Surface(
                        shape = CircleShape,
                        color = InnerCodeBg,
                    ) {
                        Text(
                            agentState.status,
                            fontSize = 11.sp,
                            color = TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                        )
                    }
                }

                OutlinedTextField(
                    value = goalInput,
                    onValueChange = { goalInput = it },
                    placeholder = { Text("Type or tap Mic to talk…", color = TextSubtle, fontSize = 13.sp) },
                    singleLine = false,
                    maxLines = 3,
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = AccentBlue,
                        unfocusedBorderColor = DividerColor,
                        focusedTextColor = TextPrimary,
                        unfocusedTextColor = TextPrimary,
                        focusedContainerColor = InnerCodeBg,
                        unfocusedContainerColor = InnerCodeBg,
                    ),
                    shape = RoundedCornerShape(14.dp),
                    modifier = Modifier.fillMaxWidth(),
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Button(
                        onClick = onLaunchVoice,
                        enabled = !agentState.running,
                        shape = CircleShape,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = AccentBlue,
                            contentColor = Color.Black,
                        ),
                        modifier = Modifier.height(44.dp),
                    ) {
                        Icon(Icons.Rounded.Mic, contentDescription = "Talk", modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Talk", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                    }

                    if (agentState.running) {
                        Button(
                            onClick = onStop,
                            shape = CircleShape,
                            colors = ButtonDefaults.buttonColors(
                                containerColor = Color(0xFFEF4444),
                                contentColor = Color.White,
                            ),
                            modifier = Modifier
                                .weight(1f)
                                .height(44.dp),
                        ) {
                            Icon(Icons.Rounded.Stop, contentDescription = "Stop", modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Stop", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                        }
                    } else {
                        Button(
                            onClick = {
                                if (goalInput.isNotBlank()) {
                                    val g = goalInput
                                    goalInput = ""
                                    onRunGoal(g)
                                }
                            },
                            shape = CircleShape,
                            colors = ButtonDefaults.buttonColors(
                                containerColor = BtnPrimaryBg,
                                contentColor = BtnPrimaryText,
                            ),
                            modifier = Modifier
                                .weight(1f)
                                .height(44.dp),
                        ) {
                            Icon(Icons.Rounded.PlayArrow, contentDescription = "Run", modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Run", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                        }
                    }
                }
            }
        }

        // API Keys & Model Settings Card
        Surface(
            shape = RoundedCornerShape(18.dp),
            color = CardSurface,
            modifier = Modifier
                .fillMaxWidth()
                .animateContentSize(),
        ) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { configExpanded = !configExpanded },
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(Icons.Rounded.Key, contentDescription = null, tint = AccentBlue, modifier = Modifier.size(18.dp))
                        Text(
                            "API Key & Model",
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = TextPrimary,
                        )
                    }
                    Text(
                        if (configExpanded) "Hide" else "${selectedProvider.label} · ${modelInput.take(18)}",
                        fontSize = 12.sp,
                        color = AccentBlue,
                    )
                }

                if (configExpanded) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        AgentProvider.entries.forEach { prov ->
                            val sel = selectedProvider == prov
                            Surface(
                                shape = CircleShape,
                                color = if (sel) AccentBlue else InnerCodeBg,
                                modifier = Modifier
                                    .clip(CircleShape)
                                    .clickable {
                                        selectedProvider = prov
                                        modelInput = prov.defaultModel
                                        baseUrlInput = prov.defaultBaseUrl
                                    },
                            ) {
                                Text(
                                    prov.label,
                                    fontSize = 11.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    color = if (sel) Color.Black else TextMuted,
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                )
                            }
                        }
                    }

                    OutlinedTextField(
                        value = apiKeyInput,
                        onValueChange = { apiKeyInput = it },
                        label = { Text("API Key", fontSize = 12.sp) },
                        singleLine = true,
                        visualTransformation = if (showKey) VisualTransformation.None else PasswordVisualTransformation(),
                        trailingIcon = {
                            IconButton(onClick = { showKey = !showKey }) {
                                Icon(
                                    if (showKey) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                                    contentDescription = "Toggle key",
                                    tint = TextMuted,
                                )
                            }
                        },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = AccentBlue,
                            unfocusedBorderColor = DividerColor,
                            focusedTextColor = TextPrimary,
                            unfocusedTextColor = TextPrimary,
                            focusedContainerColor = InnerCodeBg,
                            unfocusedContainerColor = InnerCodeBg,
                        ),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = modelInput,
                        onValueChange = { modelInput = it },
                        label = { Text("Model", fontSize = 12.sp) },
                        singleLine = true,
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = AccentBlue,
                            unfocusedBorderColor = DividerColor,
                            focusedTextColor = TextPrimary,
                            unfocusedTextColor = TextPrimary,
                            focusedContainerColor = InnerCodeBg,
                            unfocusedContainerColor = InnerCodeBg,
                        ),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    if (selectedProvider == AgentProvider.CUSTOM) {
                        OutlinedTextField(
                            value = baseUrlInput,
                            onValueChange = { baseUrlInput = it },
                            label = { Text("OpenAI-Compatible Base URL", fontSize = 12.sp) },
                            singleLine = true,
                            colors = OutlinedTextFieldDefaults.colors(
                                focusedBorderColor = AccentBlue,
                                unfocusedBorderColor = DividerColor,
                                focusedTextColor = TextPrimary,
                                unfocusedTextColor = TextPrimary,
                                focusedContainerColor = InnerCodeBg,
                                unfocusedContainerColor = InnerCodeBg,
                            ),
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }

                    Button(
                        onClick = {
                            onSaveConfig(selectedProvider, apiKeyInput, modelInput, baseUrlInput)
                            configExpanded = false
                        },
                        shape = CircleShape,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = BtnPrimaryBg,
                            contentColor = BtnPrimaryText,
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Save", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                    }
                }
            }
        }

        // Agent Transcript
        Surface(
            shape = RoundedCornerShape(18.dp),
            color = CardSurface,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Transcript", fontSize = 13.sp, color = TextMuted)
                    if (agentState.messages.isNotEmpty()) {
                        Text(
                            "Clear",
                            fontSize = 12.5.sp,
                            color = AccentBlue,
                            modifier = Modifier.clickable { onClear() },
                        )
                    }
                }
                if (agentState.messages.isEmpty()) {
                    Text(
                        "Tap Talk or type a task to run directly on-device.",
                        fontSize = 13.sp,
                        color = TextSubtle,
                    )
                } else {
                    agentState.messages.reversed().forEach { msg ->
                        val prefix = if (msg.role == "user") "You: " else "Octo: "
                        val lat = if (msg.latencyMs > 0) " (${msg.latencyMs} ms)" else ""
                        Text(
                            "$prefix${msg.text}$lat",
                            fontSize = 12.5.sp,
                            color = if (msg.role == "user") AccentBlue else TextPrimary,
                        )
                    }
                }
            }
        }
    }
}
