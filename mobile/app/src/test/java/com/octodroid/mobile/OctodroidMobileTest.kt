package com.octodroid.mobile

import com.octodroid.mobile.bridge.BridgeActRequest
import com.octodroid.mobile.bridge.BridgeActResponse
import com.octodroid.mobile.bridge.BridgeAction
import com.octodroid.mobile.bridge.filterNodesByText
import com.octodroid.mobile.bridge.parseQueryParam
import com.octodroid.mobile.kernel.ActionOutcome
import com.octodroid.mobile.kernel.ActionTimings
import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.ScreenSnapshot
import com.octodroid.mobile.kernel.SelectorResolver
import com.octodroid.mobile.kernel.UiNode
import com.octodroid.mobile.tokens.ScreenDiffEngine
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class OctodroidMobileTest {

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
            fastBatch = true,
            settleMs = 350,
            quietWindowMs = 90,
        )
        val decoded = json.decodeFromString<BridgeActRequest>(json.encodeToString(req))
        assertEquals(2, decoded.actions.size)
        assertEquals("Google Maps", decoded.actions[0].selector)
        assertEquals(true, decoded.fastBatch)
        assertEquals(350L, decoded.settleMs)
        assertEquals(90L, decoded.quietWindowMs)
    }

    @Test
    fun bridgeNodesTextFilterAndQueryParsing() {
        val nodes = sampleNodes()
        assertEquals(listOf(2), filterNodesByText(nodes, "email_input").map { it.id })
        assertEquals(listOf(3, 4), filterNodesByText(nodes, "save").map { it.id })
        assertEquals("About phone", parseQueryParam("/nodes?text=About%20phone&tier2=1", "text"))
        assertEquals(null, parseQueryParam("/nodes", "text"))
    }

    @Test
    fun bridgeActResponseCarriesFailedIndex() {
        val json = Json { ignoreUnknownKeys = true }
        val outcome = ActionOutcome(
            ok = false,
            action = "click",
            error = "Element not found",
            timings = ActionTimings(0, 0, 0, 0, 0),
        )
        val response = BridgeActResponse(false, listOf(outcome), "", failedIndex = 0)
        val decoded = json.decodeFromString<BridgeActResponse>(json.encodeToString(response))
        assertEquals(false, decoded.ok)
        assertEquals(0, decoded.failedIndex)
        assertEquals("Element not found", decoded.outcomes[0].error)
    }
}
