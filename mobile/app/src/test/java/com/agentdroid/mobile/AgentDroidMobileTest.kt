package com.agentdroid.mobile

import com.agentdroid.mobile.bridge.BridgeActRequest
import com.agentdroid.mobile.bridge.BridgeAction
import com.agentdroid.mobile.kernel.NodeBounds
import com.agentdroid.mobile.kernel.ScreenSnapshot
import com.agentdroid.mobile.kernel.SelectorResolver
import com.agentdroid.mobile.kernel.UiNode
import com.agentdroid.mobile.tokens.ScreenDiffEngine
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentDroidMobileTest {

    private fun sampleNodes(): List<UiNode> = listOf(
        UiNode(1, "android.widget.TextView", "Email", bounds = NodeBounds(40, 100, 300, 160)),
        UiNode(2, "android.widget.EditText", "", resId = "com.app:id/email_input", bounds = NodeBounds(40, 170, 900, 270), editable = true),
        UiNode(3, "android.widget.Button", "Save", resId = "com.app:id/save_a", bounds = NodeBounds(40, 400, 300, 480), clickable = true),
        UiNode(4, "android.widget.Button", "Save", resId = "com.app:id/save_b", bounds = NodeBounds(600, 400, 900, 480), clickable = true),
    )

    @Test
    fun selectorResolverSupportsSpatialAndAmbiguity() {
        val nodes = sampleNodes()
        assertEquals(2, SelectorResolver.resolve("edit:below:Email", nodes)?.id)
        assertEquals(3, SelectorResolver.resolve("#save_a", nodes)?.id)
        assertEquals(4, SelectorResolver.resolve("#4", nodes)?.id)
        assertTrue("Save" in SelectorResolver.findAmbiguousLabels(nodes))
    }

    @Test
    fun screenDiffEngineEmitsCompactDiffAndHeartbeat() {
        val engine = ScreenDiffEngine()
        val nodes = sampleNodes()
        val s1 = ScreenSnapshot("com.app", 1L, 1080, 2400, nodes)
        val full = engine.formatObservation(s1)
        assertTrue(full.contains("nodes=4"))
        assertTrue(full.contains("@170,440"))

        val unchanged = engine.formatObservation(s1.copy(timestampMs = 2L))
        assertEquals("pkg=com.app unchanged=4", unchanged)

        val updated = nodes.toMutableList().apply {
            this[1] = this[1].copy(label = "a@b.com")
        }
        val diff = engine.formatObservation(s1.copy(timestampMs = 3L, nodes = updated))
        assertTrue(diff.contains("diff (+0 ~1 -0 =3)"))
        assertTrue(diff.contains("a@b.com"))
    }

    @Test
    fun bridgeActRequestRoundTrips() {
        val json = Json { ignoreUnknownKeys = true }
        val req = BridgeActRequest(
            actions = listOf(
                BridgeAction(type = "launch", selector = "Google Maps"),
                BridgeAction(type = "click", selector = "#search"),
            ),
        )
        val decoded = json.decodeFromString<BridgeActRequest>(json.encodeToString(req))
        assertEquals(2, decoded.actions.size)
        assertEquals("Google Maps", decoded.actions[0].selector)
    }
}
