package com.octodroid.mobile

import com.octodroid.mobile.kernel.InterruptionPolicy
import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.UiNode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class InterruptionRulesTest {

    private fun node(id: Int, label: String, desc: String = "") = UiNode(
        id = id,
        cls = "android.widget.Button",
        label = label,
        desc = desc,
        bounds = NodeBounds(0, id * 100, 400, id * 100 + 80),
        clickable = true,
    )

    @Test
    fun permissionRuleOnlyDismissesWithSafeNegativeButton() {
        val policy = InterruptionPolicy()
        val allowOnly = listOf(
            node(1, "Allow Octodroid to access photos?"),
            node(2, "While using the app"),
            node(3, "Allow"),
        )
        // "Allow" is not a safe dismiss target.
        assertNull(policy.findMatch("com.google.android.permissioncontroller", allowOnly))

        val withDeny = allowOnly + node(4, "Don't allow")
        val hit = policy.findMatch("com.google.android.permissioncontroller", withDeny)
        assertNotNull(hit)
        assertEquals("permission_dialog", hit!!.rule.id)
        assertEquals(4, hit.button.id)
        assertEquals("Don't allow", hit.label)

        // Android 15 uses U+2019 in "Don’t allow"; matching must still pick the
        // safe negative button, never "While using the app".
        val curly = listOf(
            node(1, "Allow Camera to access this device’s location?"),
            node(2, "While using the app"),
            node(3, "Only this time"),
            node(4, "Don’t allow"),
        )
        val curlyHit = policy.findMatch("com.google.android.permissioncontroller", curly)
        assertNotNull(curlyHit)
        assertEquals(4, curlyHit!!.button.id)
        assertEquals("Don’t allow", curlyHit.label)
    }

    @Test
    fun matchesRateUsUpdateCrashAndAdRules() {
        val policy = InterruptionPolicy()

        val rate = listOf(node(1, "Enjoying the app?"), node(2, "Rate us now"), node(3, "Not now"))
        val rateHit = policy.findMatch("com.example.app", rate)
        assertEquals("rate_us_prompt", rateHit?.rule?.id)
        assertEquals("Not now", rateHit?.label)

        val update = listOf(node(1, "Update available"), node(2, "Later"))
        assertEquals("update_prompt", policy.findMatch("com.example.app", update)?.rule?.id)

        val crash = listOf(node(1, "Example keeps stopping"), node(2, "Close app"))
        assertEquals("crash_dialog", policy.findMatch("com.example.app", crash)?.rule?.id)

        val ad = listOf(node(1, "Advertisement"), node(2, "Skip"))
        assertEquals("ad_prompt", policy.findMatch("com.example.app", ad)?.rule?.id)
    }

    @Test
    fun normalScreensDoNotMatch() {
        val policy = InterruptionPolicy()
        val normal = listOf(node(1, "Save"), node(2, "Cancel"), node(3, "Continue"))
        assertNull(policy.findMatch("com.example.app", normal))
        assertNull(policy.findMatch("com.example.app", emptyList()))
    }

    @Test
    fun rulesCanBeListedAndToggled() {
        val policy = InterruptionPolicy()
        val rules = policy.list()
        assertTrue(rules.any { it.id == "permission_dialog" && it.enabled })
        assertTrue(policy.setEnabled("permission_dialog", false))
        assertFalse(policy.list().first { it.id == "permission_dialog" }.enabled)
        val prompt = listOf(node(1, "Allow access?"), node(2, "Don't allow"))
        assertNull(policy.findMatch("com.google.android.permissioncontroller", prompt))
        assertFalse(policy.setEnabled("missing", true))
    }
}
