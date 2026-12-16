package com.agentdroid.mobile.ui

import android.Manifest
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import com.agentdroid.mobile.R
import com.agentdroid.mobile.bridge.BridgeForegroundService
import com.agentdroid.mobile.bridge.BridgeState
import com.agentdroid.mobile.kernel.AgentAccessibilityService

private val CardBg = Color(0x0DFFFFFF)       // 5% white
private val CardBorder = Color(0x14FFFFFF)   // 8% white
private val PillBg = Color(0x14FFFFFF)       // 8% white
private val MutedText = Color(0x8CFFFFFF)    // 55% white
private val SubtleDivider = Color(0x14FFFFFF)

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
                background = Color.Black,
                surface = CardBg,
                onBackground = Color.White,
                onSurface = Color.White,
            )
            MaterialTheme(colorScheme = scheme) {
                Surface(modifier = Modifier.fillMaxSize(), color = Color.Black) {
                    OctodroidScreen()
                }
            }
        }
    }
}

@Composable
fun OctodroidScreen() {
    val context = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val bridge by BridgeState.state.collectAsState()

    val serviceConnected = AgentAccessibilityService.instance != null
    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var skipGlow by remember { mutableStateOf(false) }
    var copiedMsg by remember { mutableStateOf(false) }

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
            .background(Color.Black)
            .systemBarsPadding()
            .padding(horizontal = 20.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Centered Header
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 8.dp, bottom = 6.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(64.dp)
                    .clip(CircleShape)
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
                color = PillBg,
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(if (bridge.running) Color(0xFF22C55E) else Color(0xFFEF4444)),
                    )
                    Text(
                        if (bridge.running) "Online" else "Offline",
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        color = Color.White,
                    )
                }
            }
        }

        if (!serviceConnected) {
            ActionBanner(
                icon = Icons.Rounded.AccessibilityNew,
                text = "Allow Octodroid to view and control your screen",
                actionLabel = "Enable",
                onClick = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
            )
        }

        if (!ignoringBattery) {
            ActionBanner(
                icon = Icons.Rounded.BatteryChargingFull,
                text = "Allow background activity so Octodroid stays ready",
                actionLabel = "Allow",
                onClick = {
                    context.startActivity(
                        Intent(
                            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                            Uri.parse("package:${context.packageName}"),
                        ),
                    )
                    ignoringBattery = pm.isIgnoringBatteryOptimizations(context.packageName)
                },
            )
        }

        // Control Card
        Surface(
            shape = RoundedCornerShape(16.dp),
            color = CardBg,
            border = BorderStroke(1.dp, CardBorder),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Icon(
                            Icons.Rounded.Wifi,
                            contentDescription = null,
                            tint = if (bridge.running) Color.White else MutedText,
                        )
                        Column {
                            Text("Octodroid", fontWeight = FontWeight.Medium, fontSize = 15.sp, color = Color.White)
                            Text("Connect your computer over Wi-Fi", fontSize = 12.sp, color = MutedText)
                        }
                    }
                    Switch(
                        checked = bridge.running,
                        enabled = serviceConnected,
                        colors = switchColors,
                        onCheckedChange = { start ->
                            val intent = Intent(context, BridgeForegroundService::class.java).apply {
                                action = if (start) BridgeForegroundService.ACTION_START else BridgeForegroundService.ACTION_STOP
                            }
                            if (start) ContextCompat.startForegroundService(context, intent) else context.startService(intent)
                        },
                    )
                }

                HorizontalDivider(color = SubtleDivider)

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column {
                        Text("Minimal Overlay", fontWeight = FontWeight.Medium, fontSize = 14.sp, color = Color.White)
                        Text("Hide edge glow while working", fontSize = 12.sp, color = MutedText)
                    }
                    Switch(
                        checked = skipGlow,
                        colors = switchColors,
                        onCheckedChange = { checked ->
                            skipGlow = checked
                            AgentAccessibilityService.instance?.setSkipEdgeGlow(checked)
                        },
                    )
                }

                if (bridge.running && bridge.url.isNotBlank()) {
                    HorizontalDivider(color = SubtleDivider)
                    Text(
                        "Run this on your computer to pair",
                        fontSize = 12.sp,
                        color = MutedText,
                    )
                    Text(
                        "${bridge.url}\n${bridge.token}",
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color.White,
                    )
                    Button(
                        onClick = {
                            clipboard.setText(
                                AnnotatedString("octodroid pair ${bridge.url} ${bridge.token}"),
                            )
                            copiedMsg = true
                        },
                        shape = RoundedCornerShape(10.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = Color.White,
                            contentColor = Color.Black,
                        ),
                        modifier = Modifier.fillMaxWidth().height(44.dp),
                    ) {
                        Icon(Icons.Rounded.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(8.dp))
                        Text(if (copiedMsg) "Copied" else "Copy Pair Command", fontWeight = FontWeight.Medium)
                    }
                }
            }
        }

        // Activity Header
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "Recent Activity (${bridge.logs.size})",
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                color = MutedText,
            )
            if (bridge.logs.isNotEmpty()) {
                TextButton(
                    onClick = { BridgeState.clearLogs() },
                    colors = ButtonDefaults.textButtonColors(contentColor = Color.White),
                ) { Text("Clear") }
            }
        }

        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            items(bridge.logs.reversed()) { line ->
                Surface(
                    shape = RoundedCornerShape(10.dp),
                    color = CardBg,
                    border = BorderStroke(1.dp, CardBorder),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        line,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color.White,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun ActionBanner(
    icon: ImageVector,
    text: String,
    actionLabel: String,
    onClick: () -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = CardBg,
        border = BorderStroke(1.dp, CardBorder),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(icon, contentDescription = null, tint = Color.White, modifier = Modifier.size(18.dp))
            Text(text, modifier = Modifier.weight(1f), fontSize = 13.sp, color = Color.White)
            TextButton(
                onClick = onClick,
                colors = ButtonDefaults.textButtonColors(contentColor = Color.White),
            ) { Text(actionLabel) }
        }
    }
}
