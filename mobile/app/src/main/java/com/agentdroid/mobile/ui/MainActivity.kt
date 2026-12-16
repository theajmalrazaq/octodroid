package com.agentdroid.mobile.ui

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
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
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import com.agentdroid.mobile.R
import com.agentdroid.mobile.bridge.BridgeForegroundService
import com.agentdroid.mobile.bridge.BridgeState
import com.agentdroid.mobile.bridge.ConnectionMode
import com.agentdroid.mobile.kernel.AgentAccessibilityService
import kotlinx.coroutines.delay
import kotlin.math.PI
import kotlin.math.sin

private val BgCanvas = Color(0xFF000000)
private val CardSurface = Color(0x0DFFFFFF)     // 5% white, borderless
private val CardActive = Color(0x14FFFFFF)      // 8% white when active
private val InnerCodeBg = Color(0x12FFFFFF)
private val TextPrimary = Color(0xFFFAFAFA)
private val TextMuted = Color(0xFFA1A1AA)
private val TextSubtle = Color(0xFF71717A)

@OptIn(ExperimentalTextApi::class)
private val GoogleSansFlex = FontFamily(
    Font(
        resId = R.font.google_sans_flex,
        weight = FontWeight.Normal,
        variationSettings = FontVariation.Settings(FontVariation.weight(400)),
    ),
    Font(
        resId = R.font.google_sans_flex,
        weight = FontWeight.Medium,
        variationSettings = FontVariation.Settings(FontVariation.weight(500)),
    ),
    Font(
        resId = R.font.google_sans_flex,
        weight = FontWeight.SemiBold,
        variationSettings = FontVariation.Settings(FontVariation.weight(600)),
    ),
    Font(
        resId = R.font.google_sans_flex,
        weight = FontWeight.Bold,
        variationSettings = FontVariation.Settings(FontVariation.weight(700)),
    ),
)

private val AppTypography = Typography(
    displayLarge = TextStyle(fontFamily = GoogleSansFlex),
    headlineMedium = TextStyle(fontFamily = GoogleSansFlex),
    titleLarge = TextStyle(fontFamily = GoogleSansFlex),
    titleMedium = TextStyle(fontFamily = GoogleSansFlex),
    bodyLarge = TextStyle(fontFamily = GoogleSansFlex),
    bodyMedium = TextStyle(fontFamily = GoogleSansFlex),
    bodySmall = TextStyle(fontFamily = GoogleSansFlex),
    labelLarge = TextStyle(fontFamily = GoogleSansFlex),
    labelMedium = TextStyle(fontFamily = GoogleSansFlex),
    labelSmall = TextStyle(fontFamily = GoogleSansFlex),
)

class MainActivity : ComponentActivity() {
    private val requestNotifPermission = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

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
                primary = Color.White,
                onPrimary = Color.Black,
                background = BgCanvas,
                surface = CardSurface,
                onBackground = TextPrimary,
                onSurface = TextPrimary,
            )
            MaterialTheme(colorScheme = scheme, typography = AppTypography) {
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

    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var serviceConnected by remember { mutableStateOf(isAccessibilityEnabled(context)) }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var copiedMsg by remember(bridge.url, bridge.mode) { mutableStateOf(false) }

    // Animate octopus on open and while online
    var introPlaying by remember { mutableStateOf(true) }
    var entered by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        entered = true
        delay(1800L)
        introPlaying = false
    }
    val logoScale by animateFloatAsState(
        targetValue = if (entered) 1f else 0.8f,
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

    val switchColors = SwitchDefaults.colors(
        checkedThumbColor = Color.Black,
        checkedTrackColor = Color.White,
        checkedBorderColor = Color.White,
        uncheckedThumbColor = Color(0x99FFFFFF),
        uncheckedTrackColor = Color(0x1FFFFFFF),
        uncheckedBorderColor = Color.Transparent,
        disabledCheckedThumbColor = Color(0x66000000),
        disabledCheckedTrackColor = Color(0x40FFFFFF),
        disabledUncheckedThumbColor = Color(0x40FFFFFF),
        disabledUncheckedTrackColor = Color(0x0DFFFFFF),
        disabledUncheckedBorderColor = Color.Transparent,
    )

    val dotColor by animateColorAsState(
        targetValue = if (bridge.running) Color(0xFF22C55E) else Color(0xFFEF4444),
        animationSpec = tween(300),
        label = "dotColor",
    )

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(BgCanvas)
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
                        .size(66.dp)
                        .scale(logoScale)
                        .clip(RoundedCornerShape(18.dp))
                        .background(
                            Brush.verticalGradient(
                                listOf(Color(0xFFADD0FF), Color(0xFFFFFFFF)),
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
                            targetState = if (bridge.running) "Online · ${bridge.mode.label}" else "Offline",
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
            }
        }

        // Smooth Permission Alerts (borderless)
        item {
            AnimatedVisibility(
                visible = !serviceConnected,
                enter = fadeIn(tween(250)) + expandVertically(),
                exit = fadeOut(tween(200)) + shrinkVertically(),
            ) {
                PermissionCard(
                    icon = Icons.Rounded.AccessibilityNew,
                    title = "Accessibility required",
                    description = "On Android 13+, open App Info → ⋮ → Allow restricted settings first.",
                    primaryLabel = "Enable",
                    onPrimary = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
                    secondaryLabel = "App Info",
                    onSecondary = {
                        context.startActivity(
                            Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:${context.packageName}"),
                            ),
                        )
                    },
                )
            }
        }

        item {
            AnimatedVisibility(
                visible = !ignoringBattery,
                enter = fadeIn(tween(250)) + expandVertically(),
                exit = fadeOut(tween(200)) + shrinkVertically(),
            ) {
                PermissionCard(
                    icon = Icons.Rounded.BatteryChargingFull,
                    title = "Background activity",
                    description = "Keep Octodroid ready without battery pauses.",
                    primaryLabel = "Allow",
                    onPrimary = {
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

        // 3 Separate Mode Toggle Cards (one active at a time, borderless, smooth animations)
        items(ConnectionMode.entries, key = { it.name }) { mode ->
            val isActive = bridge.running && bridge.mode == mode
            ModeToggleCard(
                mode = mode,
                active = isActive,
                enabled = serviceConnected,
                statusNote = if (isActive) bridge.statusNote else "",
                pairUrl = if (isActive) bridge.url else "",
                pairToken = if (isActive) bridge.token else "",
                copied = copiedMsg,
                switchColors = switchColors,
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
            )
        }

        // Activity Section
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 6.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Activity",
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                    color = TextMuted,
                )
                if (bridge.logs.isNotEmpty()) {
                    Text(
                        "Clear",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        color = TextMuted,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .clickable { BridgeState.clearLogs() }
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }
        }

        if (bridge.logs.isEmpty()) {
            item {
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = CardSurface,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        "No recent actions yet.",
                        fontSize = 13.sp,
                        color = TextSubtle,
                        modifier = Modifier.padding(16.dp),
                    )
                }
            }
        } else {
            items(bridge.logs.reversed()) { line ->
                Surface(
                    shape = RoundedCornerShape(10.dp),
                    color = CardSurface,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        line,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = TextPrimary,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun ModeToggleCard(
    mode: ConnectionMode,
    active: Boolean,
    enabled: Boolean,
    statusNote: String,
    pairUrl: String,
    pairToken: String,
    copied: Boolean,
    switchColors: SwitchColors,
    onToggle: (Boolean) -> Unit,
    onCopy: (String) -> Unit,
) {
    val bgColor by animateColorAsState(
        targetValue = if (active) CardActive else CardSurface,
        animationSpec = tween(250),
        label = "cardBg",
    )
    val iconTint by animateColorAsState(
        targetValue = if (active) TextPrimary else TextMuted,
        animationSpec = tween(250),
        label = "iconTint",
    )

    val (icon, title, subtitle) = when (mode) {
        ConnectionMode.WIFI -> Triple(
            Icons.Rounded.Wifi,
            "Wi-Fi",
            "Connect over your local network",
        )
        ConnectionMode.PUBLIC -> Triple(
            Icons.Rounded.Public,
            "Public",
            "Shareable HTTPS link via Pinggy",
        )
        ConnectionMode.USB -> Triple(
            Icons.Rounded.Usb,
            "USB",
            "Direct cable connection",
        )
    }

    Surface(
        shape = RoundedCornerShape(16.dp),
        color = bgColor,
        modifier = Modifier
            .fillMaxWidth()
            .animateContentSize(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ),
    ) {
        Column(modifier = Modifier.padding(16.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        icon,
                        contentDescription = null,
                        tint = iconTint,
                        modifier = Modifier.size(20.dp),
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(title, fontWeight = FontWeight.Medium, fontSize = 15.sp, color = TextPrimary)
                        Text(subtitle, fontSize = 12.5.sp, color = TextMuted)
                    }
                }
                Switch(
                    checked = active,
                    enabled = enabled,
                    colors = switchColors,
                    onCheckedChange = onToggle,
                )
            }

            AnimatedVisibility(
                visible = active && (statusNote.isNotBlank() || pairUrl.isNotBlank()),
                enter = fadeIn(tween(220)) + expandVertically(),
                exit = fadeOut(tween(150)) + shrinkVertically(),
            ) {
                Column(
                    modifier = Modifier.padding(top = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (statusNote.isNotBlank()) {
                        Text(statusNote, fontSize = 12.sp, color = TextMuted)
                    }

                    if (pairUrl.isNotBlank()) {
                        val pairCmd = "octodroid pair $pairUrl $pairToken"
                        Surface(
                            shape = RoundedCornerShape(10.dp),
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
                            shape = RoundedCornerShape(10.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = Color.White,
                                contentColor = Color.Black,
                            ),
                            modifier = Modifier.fillMaxWidth().height(40.dp),
                        ) {
                            Icon(
                                if (copied) Icons.Rounded.Check else Icons.Rounded.ContentCopy,
                                contentDescription = null,
                                modifier = Modifier.size(15.dp),
                            )
                            Spacer(Modifier.width(8.dp))
                            Text(
                                if (copied) "Copied to clipboard" else "Copy pair command",
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PermissionCard(
    icon: ImageVector,
    title: String,
    description: String,
    primaryLabel: String,
    onPrimary: () -> Unit,
    secondaryLabel: String? = null,
    onSecondary: (() -> Unit)? = null,
) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = CardSurface,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(icon, contentDescription = null, tint = TextPrimary, modifier = Modifier.size(18.dp))
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(title, fontSize = 13.sp, fontWeight = FontWeight.Medium, color = TextPrimary)
                    Text(description, fontSize = 12.sp, color = TextMuted)
                }
                if (secondaryLabel == null) {
                    Button(
                        onClick = onPrimary,
                        shape = RoundedCornerShape(8.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = Color.White,
                            contentColor = Color.Black,
                        ),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                        modifier = Modifier.height(32.dp),
                    ) {
                        Text(primaryLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }
            if (secondaryLabel != null && onSecondary != null) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Button(
                        onClick = onSecondary,
                        shape = RoundedCornerShape(8.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = InnerCodeBg,
                            contentColor = TextPrimary,
                        ),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier.weight(1f).height(34.dp),
                    ) {
                        Text(secondaryLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                    Button(
                        onClick = onPrimary,
                        shape = RoundedCornerShape(8.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = Color.White,
                            contentColor = Color.Black,
                        ),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier.weight(1f).height(34.dp),
                    ) {
                        Text(primaryLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }
        }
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
        val pad = sz * 0.18f
        val cell = (sz - pad * 2f) / 12f
        val color = Color(0xFF040404)

        fun px(gx: Float, gy: Float, gw: Float, gh: Float) {
            drawRect(
                color = color,
                topLeft = Offset(pad + gx * cell, pad + gy * cell),
                size = Size(gw * cell, gh * cell),
            )
        }

        val waveOuterL = if (animate) (sin(phase.toDouble()) * 0.45).toFloat() else 0f
        val waveInnerL = if (animate) (sin(phase.toDouble() + 1.1) * 0.40).toFloat() else 0f
        val waveInnerR = if (animate) (sin(phase.toDouble() + 2.2) * 0.40).toFloat() else 0f
        val waveOuterR = if (animate) (sin(phase.toDouble() + 3.3) * 0.45).toFloat() else 0f

        // Head & body
        px(3f, 1f, 5f, 1f)
        px(2f, 2f, 1f, 5f)
        px(8f, 2f, 1f, 5f)
        px(3f, 2f, 5f, 2f)
        px(3f, 4f, 1f, 2f)
        px(5f, 4f, 1f, 2f)
        px(7f, 4f, 1f, 2f)
        px(3f, 6f, 5f, 1f)
        px(3f, 7f, 5f, 1f)

        // Animated tentacles
        px(2f, 8f + waveOuterL * 0.5f, 1f, 2f)
        px(0f, 10f + waveOuterL, 2f, 1f)

        px(4f, 8f + waveInnerL * 0.5f, 1f, 3f)
        px(3f, 11f + waveInnerL, 1f, 1f)

        px(6f, 8f + waveInnerR * 0.5f, 1f, 3f)
        px(7f, 11f + waveInnerR, 1f, 1f)

        px(8f, 8f + waveOuterR * 0.5f, 1f, 2f)
        px(9f, 10f + waveOuterR, 2f, 1f)
    }
}
