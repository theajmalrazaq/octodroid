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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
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
            val lightScheme = lightColorScheme(
                primary = Color(0xFF2563EB),
                secondary = Color(0xFF10B981),
                background = Color(0xFFF3F6FB),
                surface = Color(0xB8FFFFFF),
                onBackground = Color(0xFF0F172A),
                onSurface = Color(0xFF0F172A),
            )
            MaterialTheme(colorScheme = lightScheme) {
                AgentDroidBridgeScreen()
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
    var copiedMsg by remember { mutableStateOf(false) }

    val backdrop = Brush.radialGradient(
        colors = listOf(
            Color(0xFFFCE7D6),
            Color(0xFFE0ECFF),
            Color(0xFFEFE6FA),
            Color(0xFFF6F8FC),
        ),
        center = Offset(750f, 550f),
        radius = 1600f,
    )

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(backdrop)
            .systemBarsPadding(),
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 20.dp, vertical = 14.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Minimalist floating top bar
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Surface(
                    shape = CircleShape,
                    color = Color(0xCCFFFFFF),
                    border = BorderStroke(1.dp, Color(0xFFFFFFFF)),
                    shadowElevation = 2.dp,
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(9.dp)
                                .clip(CircleShape)
                                .background(if (bridge.running) Color(0xFF10B981) else Color(0xFF94A3B8)),
                        )
                        Text(
                            if (bridge.running) "Online" else "Offline",
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            color = Color(0xFF0F172A),
                        )
                    }
                }

                Surface(
                    shape = CircleShape,
                    color = Color(0xCCFFFFFF),
                    border = BorderStroke(1.dp, Color(0xFFFFFFFF)),
                    shadowElevation = 2.dp,
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            Icons.Rounded.Bolt,
                            contentDescription = null,
                            tint = Color(0xFF2563EB),
                            modifier = Modifier.size(16.dp),
                        )
                        Text(
                            "Zero ADB • Rust",
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            color = Color(0xFF334155),
                        )
                    }
                }
            }

            // Hero greeting
            Column(modifier = Modifier.padding(top = 6.dp, bottom = 4.dp)) {
                Text(
                    "AgentDroid",
                    fontSize = 30.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = Color(0xFF0F172A),
                )
                Text(
                    "On-device Accessibility kernel ready for your laptop brain.",
                    fontSize = 14.sp,
                    color = Color(0xFF475569),
                )
            }

            if (!serviceConnected) {
                GlassBanner(
                    icon = Icons.Rounded.AccessibilityNew,
                    tint = Color(0xFFDC2626),
                    text = "Enable Accessibility Kernel to grant UI control",
                    actionLabel = "Enable",
                    onClick = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
                )
            }

            if (!ignoringBattery) {
                GlassBanner(
                    icon = Icons.Rounded.BatteryChargingFull,
                    tint = Color(0xFF2563EB),
                    text = "Allow unrestricted battery for background runs",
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

            // Main frosted glass bridge card
            Surface(
                shape = RoundedCornerShape(26.dp),
                color = Color(0xCCFFFFFF),
                border = BorderStroke(1.dp, Color(0xFFFFFFFF)),
                shadowElevation = 4.dp,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Surface(
                                shape = CircleShape,
                                color = Color(0xFF2563EB).copy(alpha = 0.12f),
                                modifier = Modifier.size(40.dp),
                            ) {
                                Box(contentAlignment = Alignment.Center) {
                                    Icon(
                                        Icons.Rounded.Wifi,
                                        contentDescription = null,
                                        tint = Color(0xFF2563EB),
                                    )
                                }
                            }
                            Column {
                                Text("Wi-Fi Code Mode Bridge", fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
                                Text("Edge-lock overlay + HITL ready", fontSize = 12.sp, color = Color(0xFF64748B))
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

                    if (bridge.running && bridge.url.isNotBlank()) {
                        HorizontalDivider(color = Color(0x1A0F172A))
                        Text(
                            "URL:   ${bridge.url}\nToken: ${bridge.token}",
                            fontFamily = FontFamily.Monospace,
                            fontSize = 12.sp,
                            color = Color(0xFF1E293B),
                        )
                        Button(
                            onClick = {
                                clipboard.setText(
                                    AnnotatedString("agentdroid pair ${bridge.url} ${bridge.token}"),
                                )
                                copiedMsg = true
                            },
                            shape = RoundedCornerShape(16.dp),
                            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF2563EB)),
                            modifier = Modifier.fillMaxWidth().height(46.dp),
                        ) {
                            Icon(Icons.Rounded.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(if (copiedMsg) "Copied Pair Command!" else "Copy `agentdroid pair` Command")
                        }
                    }
                }
            }

            // Live Action Feed header
            Row(
                modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Live Action Feed (${bridge.logs.size})",
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                    color = Color(0xFF475569),
                )
                if (bridge.logs.isNotEmpty()) {
                    TextButton(onClick = { BridgeState.clearLogs() }) { Text("Clear") }
                }
            }

            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(bridge.logs.reversed()) { line ->
                    Surface(
                        shape = RoundedCornerShape(16.dp),
                        color = Color(0xB8FFFFFF),
                        border = BorderStroke(1.dp, Color(0xFFFFFFFF)),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            line,
                            fontFamily = FontFamily.Monospace,
                            fontSize = 12.sp,
                            color = Color(0xFF1E293B),
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun GlassBanner(
    icon: ImageVector,
    tint: Color,
    text: String,
    actionLabel: String,
    onClick: () -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(18.dp),
        color = Color(0xCCFFFFFF),
        border = BorderStroke(1.dp, Color(0xFFFFFFFF)),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(20.dp))
            Text(text, modifier = Modifier.weight(1f), fontSize = 13.sp, color = Color(0xFF1E293B))
            TextButton(onClick = onClick) { Text(actionLabel) }
        }
    }
}
