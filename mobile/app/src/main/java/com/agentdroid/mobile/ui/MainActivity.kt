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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import com.agentdroid.mobile.bridge.BridgeForegroundService
import com.agentdroid.mobile.bridge.BridgeState
import com.agentdroid.mobile.kernel.AgentAccessibilityService

class MainActivity : ComponentActivity() {
    private val requestNotifPermission = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestNotifPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        setContent {
            val scheme = lightColorScheme(
                primary = Color(0xFF1A73E8),
                background = Color(0xFFF8F9FA),
                surface = Color(0xFFFFFFFF),
                onBackground = Color(0xFF111827),
                onSurface = Color(0xFF111827),
            )
            MaterialTheme(colorScheme = scheme) {
                Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    AgentDroidBridgeScreen()
                }
            }
        }
    }
}

@Composable
fun AgentDroidBridgeScreen() {
    val context = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val bridge by BridgeState.state.collectAsState()

    val serviceConnected = AgentAccessibilityService.instance != null
    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var skipGlow by remember { mutableStateOf(false) }
    var copiedMsg by remember { mutableStateOf(false) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .systemBarsPadding()
            .padding(horizontal = 20.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Header
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column {
                Text(
                    "AgentDroid",
                    fontSize = 24.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = Color(0xFF111827),
                )
                Text(
                    "On-device Accessibility Bridge",
                    fontSize = 13.sp,
                    color = Color(0xFF6B7280),
                )
            }
            Surface(
                shape = CircleShape,
                color = Color(0xFFFFFFFF),
                border = BorderStroke(1.dp, Color(0xFFE5E7EB)),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(if (bridge.running) Color(0xFF16A34A) else Color(0xFF9CA3AF)),
                    )
                    Text(
                        if (bridge.running) "Online" else "Offline",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        color = Color(0xFF111827),
                    )
                }
            }
        }

        if (!serviceConnected) {
            ActionBanner(
                icon = Icons.Rounded.AccessibilityNew,
                tint = Color(0xFFDC2626),
                text = "Accessibility service is disabled",
                actionLabel = "Enable",
                onClick = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
            )
        }

        if (!ignoringBattery) {
            ActionBanner(
                icon = Icons.Rounded.BatteryChargingFull,
                tint = Color(0xFF1A73E8),
                text = "Unrestricted battery keeps bridge active",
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

        // Bridge Control Card
        Surface(
            shape = RoundedCornerShape(16.dp),
            color = Color(0xFFFFFFFF),
            border = BorderStroke(1.dp, Color(0xFFE5E7EB)),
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
                            tint = if (bridge.running) Color(0xFF1A73E8) else Color(0xFF6B7280),
                        )
                        Column {
                            Text("Wi-Fi Bridge", fontWeight = FontWeight.Medium, fontSize = 15.sp)
                            Text("Rust CLI • Zero ADB • Port 18999", fontSize = 12.sp, color = Color(0xFF6B7280))
                        }
                    }
                    Switch(
                        checked = bridge.running,
                        enabled = serviceConnected,
                        onCheckedChange = { start ->
                            val intent = Intent(context, BridgeForegroundService::class.java).apply {
                                action = if (start) BridgeForegroundService.ACTION_START else BridgeForegroundService.ACTION_STOP
                            }
                            if (start) ContextCompat.startForegroundService(context, intent) else context.startService(intent)
                        },
                    )
                }

                HorizontalDivider(color = Color(0xFFF3F4F6))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column {
                        Text("Skip Edge Glow", fontWeight = FontWeight.Medium, fontSize = 14.sp)
                        Text("Show bottom status pill only", fontSize = 12.sp, color = Color(0xFF6B7280))
                    }
                    Switch(
                        checked = skipGlow,
                        onCheckedChange = { checked ->
                            skipGlow = checked
                            AgentAccessibilityService.instance?.setSkipEdgeGlow(checked)
                        },
                    )
                }

                if (bridge.running && bridge.url.isNotBlank()) {
                    HorizontalDivider(color = Color(0xFFF3F4F6))
                    Text(
                        "${bridge.url}\n${bridge.token}",
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color(0xFF374151),
                    )
                    Button(
                        onClick = {
                            clipboard.setText(
                                AnnotatedString("agentdroid pair ${bridge.url} ${bridge.token}"),
                            )
                            copiedMsg = true
                        },
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.fillMaxWidth().height(44.dp),
                    ) {
                        Icon(Icons.Rounded.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(8.dp))
                        Text(if (copiedMsg) "Copied" else "Copy Pair Command")
                    }
                }
            }
        }

        // Action Log Header
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "Action Log (${bridge.logs.size})",
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                color = Color(0xFF4B5563),
            )
            if (bridge.logs.isNotEmpty()) {
                TextButton(onClick = { BridgeState.clearLogs() }) { Text("Clear") }
            }
        }

        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            items(bridge.logs.reversed()) { line ->
                Surface(
                    shape = RoundedCornerShape(10.dp),
                    color = Color(0xFFFFFFFF),
                    border = BorderStroke(1.dp, Color(0xFFE5E7EB)),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        line,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color(0xFF1F2937),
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
    tint: Color,
    text: String,
    actionLabel: String,
    onClick: () -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = Color(0xFFFFFFFF),
        border = BorderStroke(1.dp, Color(0xFFE5E7EB)),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(18.dp))
            Text(text, modifier = Modifier.weight(1f), fontSize = 13.sp, color = Color(0xFF1F2937))
            TextButton(onClick = onClick) { Text(actionLabel) }
        }
    }
}
