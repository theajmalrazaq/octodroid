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
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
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
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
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

// shadcn/ui inspired dark tokens on pure black canvas
private val BgCanvas = Color(0xFF000000)
private val CardSurface = Color(0x0DFFFFFF)     // 5% white
private val InnerCodeBg = Color(0x14FFFFFF)     // 8% white
private val BorderSubtle = Color(0x1AFFFFFF)    // 10% white
private val TextPrimary = Color(0xFFFAFAFA)
private val TextMuted = Color(0xFFA1A1AA)       // zinc-400
private val TextSubtle = Color(0xFF71717A)      // zinc-500

class MainActivity : ComponentActivity() {
    private val requestNotifPermission = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        @Suppress("DEPRECATION")
        window.statusBarColor = android.graphics.Color.BLACK
        @Suppress("DEPRECATION")
        window.navigationBarColor = android.graphics.Color.BLACK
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

    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var serviceConnected by remember { mutableStateOf(isAccessibilityEnabled(context)) }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var copiedMsg by remember(bridge.url, bridge.mode) { mutableStateOf(false) }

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

    // Also poll briefly if service was just toggled on and is still binding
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

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(BgCanvas)
            .systemBarsPadding()
            .padding(horizontal = 20.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // Centered Squircle Header + shadcn Badge
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 12.dp, bottom = 4.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(64.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(
                        Brush.verticalGradient(
                            listOf(Color(0xFFADD0FF), Color(0xFFFFFFFF)),
                        ),
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Image(
                    painter = painterResource(R.drawable.ic_launcher_fg),
                    contentDescription = "Octodroid",
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.size(72.dp),
                )
            }

            Surface(
                shape = CircleShape,
                color = CardSurface,
                border = BorderStroke(1.dp, BorderSubtle),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(if (bridge.running) Color(0xFF22C55E) else Color(0xFFEF4444)),
                    )
                    Text(
                        if (bridge.running) "Online · ${bridge.mode.label}" else "Offline",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        color = TextPrimary,
                    )
                }
            }
        }

        if (!serviceConnected) {
            ShadcnAlert(
                icon = Icons.Rounded.AccessibilityNew,
                title = "Accessibility required",
                description = "On Android 13+, open App Info → ⋮ → Allow restricted settings first.",
                actionLabel = "Enable",
                onClick = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
                secondaryActionLabel = "App Info",
                onSecondaryClick = {
                    context.startActivity(
                        Intent(
                            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                            Uri.parse("package:${context.packageName}"),
                        ),
                    )
                },
            )
        }

        if (!ignoringBattery) {
            ShadcnAlert(
                icon = Icons.Rounded.BatteryChargingFull,
                title = "Background activity",
                description = "Keep Octodroid ready without battery pauses.",
                actionLabel = "Allow",
                onClick = {
                    context.startActivity(
                        Intent(
                            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                            Uri.parse("package:${context.packageName}"),
                        ),
                    )
                },
            )
        }

        // shadcn Card: Connection Control (1 mode active at a time)
        Surface(
            shape = RoundedCornerShape(12.dp),
            color = CardSurface,
            border = BorderStroke(1.dp, BorderSubtle),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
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
                            when (bridge.mode) {
                                ConnectionMode.WIFI -> Icons.Rounded.Wifi
                                ConnectionMode.PUBLIC -> Icons.Rounded.Public
                                ConnectionMode.USB -> Icons.Rounded.Usb
                            },
                            contentDescription = null,
                            tint = if (bridge.running) TextPrimary else TextMuted,
                            modifier = Modifier.size(20.dp),
                        )
                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text("Octodroid", fontWeight = FontWeight.Medium, fontSize = 15.sp, color = TextPrimary)
                            Text(
                                when (bridge.mode) {
                                    ConnectionMode.WIFI -> "Connect over local Wi-Fi"
                                    ConnectionMode.PUBLIC -> "Public shareable HTTPS link via Pinggy"
                                    ConnectionMode.USB -> "Direct cable connection via USB"
                                },
                                fontSize = 13.sp,
                                color = TextMuted,
                            )
                        }
                    }
                    Switch(
                        checked = bridge.running,
                        enabled = serviceConnected,
                        colors = switchColors,
                        onCheckedChange = { start ->
                            if (start) startBridge(context, bridge.mode) else stopBridge(context)
                        },
                    )
                }

                // 3-way mutually exclusive selector: Wi-Fi | Public | USB
                Surface(
                    shape = RoundedCornerShape(8.dp),
                    color = InnerCodeBg,
                    border = BorderStroke(1.dp, BorderSubtle),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        modifier = Modifier.padding(3.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        ConnectionMode.entries.forEach { mode ->
                            val selected = bridge.mode == mode
                            val icon = when (mode) {
                                ConnectionMode.WIFI -> Icons.Rounded.Wifi
                                ConnectionMode.PUBLIC -> Icons.Rounded.Public
                                ConnectionMode.USB -> Icons.Rounded.Usb
                            }
                            Surface(
                                shape = RoundedCornerShape(6.dp),
                                color = if (selected) Color.White else Color.Transparent,
                                modifier = Modifier
                                    .weight(1f)
                                    .clip(RoundedCornerShape(6.dp))
                                    .clickable {
                                        BridgeState.setMode(mode)
                                        if (bridge.running) {
                                            startBridge(context, mode)
                                        }
                                    },
                            ) {
                                Row(
                                    modifier = Modifier.padding(vertical = 8.dp),
                                    horizontalArrangement = Arrangement.Center,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Icon(
                                        icon,
                                        contentDescription = null,
                                        tint = if (selected) Color.Black else TextMuted,
                                        modifier = Modifier.size(15.dp),
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text(
                                        mode.label,
                                        fontSize = 12.sp,
                                        fontWeight = FontWeight.Medium,
                                        color = if (selected) Color.Black else TextMuted,
                                    )
                                }
                            }
                        }
                    }
                }

                if (bridge.running) {
                    if (bridge.statusNote.isNotBlank()) {
                        Text(
                            bridge.statusNote,
                            fontSize = 12.sp,
                            color = TextMuted,
                        )
                    }

                    if (bridge.url.isNotBlank()) {
                        val pairCmd = "octodroid pair ${bridge.url} ${bridge.token}"
                        HorizontalDivider(color = BorderSubtle)
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                if (bridge.mode == ConnectionMode.PUBLIC) "Shareable pair command" else "Pair command",
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                color = TextMuted,
                            )
                            Surface(
                                shape = RoundedCornerShape(8.dp),
                                color = InnerCodeBg,
                                border = BorderStroke(1.dp, BorderSubtle),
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
                                onClick = {
                                    clipboard.setText(AnnotatedString(pairCmd))
                                    copiedMsg = true
                                },
                                shape = RoundedCornerShape(8.dp),
                                colors = ButtonDefaults.buttonColors(
                                    containerColor = Color.White,
                                    contentColor = Color.Black,
                                ),
                                modifier = Modifier.fillMaxWidth().height(40.dp),
                            ) {
                                Icon(
                                    if (copiedMsg) Icons.Rounded.Check else Icons.Rounded.ContentCopy,
                                    contentDescription = null,
                                    modifier = Modifier.size(15.dp),
                                )
                                Spacer(Modifier.width(8.dp))
                                Text(
                                    if (copiedMsg) "Copied to clipboard" else "Copy pair command",
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    }
                }
            }
        }

        // Activity Section
        Row(
            modifier = Modifier.fillMaxWidth(),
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
                TextButton(
                    onClick = { BridgeState.clearLogs() },
                    colors = ButtonDefaults.textButtonColors(contentColor = TextMuted),
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                ) { Text("Clear", fontSize = 12.sp) }
            }
        }

        if (bridge.logs.isEmpty()) {
            Surface(
                shape = RoundedCornerShape(12.dp),
                color = CardSurface,
                border = BorderStroke(1.dp, BorderSubtle),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    "No recent actions yet.",
                    fontSize = 13.sp,
                    color = TextSubtle,
                    modifier = Modifier.padding(16.dp),
                )
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                items(bridge.logs.reversed()) { line ->
                    Surface(
                        shape = RoundedCornerShape(8.dp),
                        color = CardSurface,
                        border = BorderStroke(1.dp, BorderSubtle),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            line,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 12.sp,
                            color = TextPrimary,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 9.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ShadcnAlert(
    icon: ImageVector,
    title: String,
    description: String,
    actionLabel: String,
    onClick: () -> Unit,
    secondaryActionLabel: String? = null,
    onSecondaryClick: (() -> Unit)? = null,
) {
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = CardSurface,
        border = BorderStroke(1.dp, BorderSubtle),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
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
                if (secondaryActionLabel == null) {
                    OutlinedButton(
                        onClick = onClick,
                        shape = RoundedCornerShape(8.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = TextPrimary),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier.height(32.dp),
                    ) {
                        Text(actionLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }
            if (secondaryActionLabel != null && onSecondaryClick != null) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = onSecondaryClick,
                        shape = RoundedCornerShape(8.dp),
                        border = BorderStroke(1.dp, BorderSubtle),
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = TextPrimary),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier.weight(1f).height(34.dp),
                    ) {
                        Text(secondaryActionLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                    Button(
                        onClick = onClick,
                        shape = RoundedCornerShape(8.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = Color.White,
                            contentColor = Color.Black,
                        ),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier.weight(1f).height(34.dp),
                    ) {
                        Text(actionLabel, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }
        }
    }
}
