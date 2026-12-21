package com.octodroid.mobile

import com.octodroid.mobile.kernel.BatchStepPolicy
import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.PostconditionVerdict
import com.octodroid.mobile.kernel.SafetyAction
import com.octodroid.mobile.kernel.SafetyGate
import com.octodroid.mobile.kernel.StepStatus
import com.octodroid.mobile.kernel.UiNode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BatchStepPolicyTest {

    private fun node(
        id: Int,
        label: String = "",
        desc: String = "",
        resId: String = "",
        cls: String = "android.widget.Button",
        clickable: Boolean = true,
        editable: Boolean = false,
    ) = UiNode(
        id = id,
        cls = cls,
        label = label,
        desc = desc,
        resId = resId,
        bounds = NodeBounds(0, id * 50, 200, id * 50 + 40),
        clickable = clickable,
        editable = editable,
    )

    @Test
    fun retriesBlockedForMutatingActions() {
        assertEquals(0, BatchStepPolicy.allowedRetries("click", 2))
        assertEquals(0, BatchStepPolicy.allowedRetries("tap", 2))
        assertEquals(0, BatchStepPolicy.allowedRetries("fill", 2))
        assertEquals(0, BatchStepPolicy.allowedRetries("press_enter", 2))
        assertEquals(2, BatchStepPolicy.allowedRetries("wait_for", 5))
        assertEquals(1, BatchStepPolicy.allowedRetries("scroll_to", 1))
    }

    @Test
    fun uncertainStatusMapsToFalseForLegacyOk() {
        assertTrue(StepStatus.SUCCESS.toLegacyOk())
        assertTrue(StepStatus.RECOVERED.toLegacyOk())
        assertTrue(StepStatus.SKIPPED.toLegacyOk())
        assertFalse(StepStatus.UNCERTAIN.toLegacyOk())
        assertFalse(StepStatus.FAILED.toLegacyOk())
        assertFalse(StepStatus.REQUIRES_CONFIRMATION.toLegacyOk())
    }

    @Test
    fun fallbackSelectorRecoversUniqueMatchAndFailsClosedOnAmbiguity() {
        val uniqueNodes = listOf(node(1, label = "Continue"))
        val ok = BatchStepPolicy.resolveWithAlternatives("Next", listOf("Continue"), uniqueNodes)
        assertNotNull(ok.node)
        assertEquals("Continue", ok.usedSelector)
        assertTrue(ok.recovered)
        assertFalse(ok.ambiguous)

        val ambiguousNodes = listOf(node(1, label = "Add"), node(2, label = "Add"))
        val bad = BatchStepPolicy.resolveWithAlternatives("Next", listOf("Add"), ambiguousNodes)
        assertNull(bad.node)
        assertTrue(bad.ambiguous)
    }

    @Test
    fun expectNotInDistinguishesComposerFromSentMessage() {
        val unsent = listOf(
            node(1, label = "Hello John", resId = "msg:id/composer", cls = "android.widget.EditText", editable = true),
        )
        val failCheck = BatchStepPolicy.evaluatePostconditions(
            expect = "Hello John",
            expectGone = "",
            expectNotIn = "edit:composer=>Hello John",
            afterNodes = unsent,
            diffText = "",
        )
        assertEquals(PostconditionVerdict.FAILED, failCheck.verdict)

        val sent = listOf(
            node(1, label = "", resId = "msg:id/composer", cls = "android.widget.EditText", editable = true),
            node(2, label = "Hello John", resId = "msg:id/bubble", cls = "android.widget.TextView", clickable = false),
        )
        val passCheck = BatchStepPolicy.evaluatePostconditions(
            expect = "Hello John",
            expectGone = "",
            expectNotIn = "id:composer=>Hello John",
            afterNodes = sent,
            diffText = "",
        )
        assertEquals(PostconditionVerdict.VERIFIED, passCheck.verdict)
    }

    @Test
    fun safetyGateCatchesDeletePhrasesAndResolvedNodes() {
        val gate = SafetyGate()
        val verdict = gate.evaluate(SafetyAction(type = "click", selector = "Delete account"))
        assertTrue(verdict.requiresConfirmation)
        assertEquals("delete", verdict.category)

        val resolved = node(1, label = "Send", resId = "app:id/send_btn")
        val nodeVerdict = gate.evaluateNode("click", resolved, "com.example.app")
        assertTrue(nodeVerdict.requiresConfirmation)
        assertEquals("send", nodeVerdict.category)
    }
}
