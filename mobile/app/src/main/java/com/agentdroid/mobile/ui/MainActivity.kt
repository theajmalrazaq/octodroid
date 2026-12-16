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
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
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
            val darkScheme = darkColorScheme(
                primary = Color(0xFF56B4FF),
                secondary = Color(0xFF34D399),
                background = Color(0xFF0B0F17),
                surface = Color(0xFF131924),
                surfaceVariant = Color(0xFF1B2332),
            )
            MaterialTheme(colorScheme = darkScheme) {
                Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    AgentDroidBridgeScreen()
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AgentDroidBridgeScreen() {
    val context = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val bridge by BridgeState.state.collectAsState()

    val serviceConnected = AgentAccessibilityService.instance != null
    val pm = remember { context.getSystemService(Context.POWER_SERVICE) as PowerManager }
    var ignoringBattery by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(context.packageName)) }
    var copiedMsg by remember { mutableStateOf(false) }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
                title = {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Icon(Icons.Rounded.Bolt, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
                        Text("AgentDroid", fontWeight = FontWeight.Bold)
                    }
                },
                actions = {
                    AssistChip(
                        onClick = {},
                        leadingIcon = {
                            Icon(
                                if (bridge.running) Icons.Rounded.Wifi else Icons.Rounded.WifiOff,
                                contentDescription = null,
                                tint = if (bridge.running) MaterialTheme.colorScheme.secondary else MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.size(16.dp),
                            )
                        },
                        label = { Text(if (bridge.running) "Online" else "Offline") },
                    )
                    Spacer(Modifier.width(10.dp))
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (!serviceConnected) {
                StatusBanner(
                    icon = Icons.Rounded.AccessibilityNew,
                    text = "Enable Accessibility Kernel (Zero ADB)",
                    actionLabel = "Enable",
                    containerColor = MaterialTheme.colorScheme.errorContainer,
                    onClick = { context.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) },
                )
            }

            if (!ignoringBattery) {
                StatusBanner(
                    icon = Icons.Rounded.BatteryChargingFull,
                    text = "Allow unrestricted battery for background bridge",
                    actionLabel = "Allow",
                    containerColor = MaterialTheme.colorScheme.surfaceVariant,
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

            Card(
                shape = RoundedCornerShape(18.dp),
                colors = CardDefaults.cardColors(
                    containerColor = if (bridge.running) MaterialTheme.colorScheme.surfaceVariant else MaterialTheme.colorScheme.surface,
                ),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Icon(Icons.Rounded.Wifi, contentDescription = null, tint = MaterialTheme.colorScheme.primary)
                            Column {
                                Text("Code Mode Wi-Fi Bridge", style = MaterialTheme.typography.titleMedium)
                                Text("Zero MCP • Zero ADB • Laptop Brain", style = MaterialTheme.typography.bodySmall)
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
                        HorizontalDivider()
                        Text(
                            "URL:   ${bridge.url}\nToken: ${bridge.token}",
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.bodySmall,
                        )
                        Button(
                            onClick = {
                                clipboard.setText(
                                    AnnotatedString("python3 bridge/codemode.py pair ${bridge.url} ${bridge.token}"),
                                )
                                copiedMsg = true
                            },
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Rounded.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(6.dp))
                            Text(if (copiedMsg) "Copied Pair Command!" else "Copy Laptop Pair Command")
                        }
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Live Action Feed (${bridge.logs.size})", style = MaterialTheme.typography.titleSmall)
                if (bridge.logs.isNotEmpty()) {
                    TextButton(onClick = { BridgeState.clearLogs() }) { Text("Clear") }
                }
            }

            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                items(bridge.logs.reversed()) { line ->
                    Card(
                        shape = RoundedCornerShape(10.dp),
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            line,
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun StatusBanner(
    icon: ImageVector,
    text: String,
    actionLabel: String,
    containerColor: Color,
    onClick: () -> Unit,
) {
    Card(
        colors = CardDefaults.cardColors(containerColor = containerColor),
        shape = RoundedCornerShape(14.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(20.dp))
            Text(text, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
            TextButton(onClick = onClick) { Text(actionLabel) }
        }
    }
}
