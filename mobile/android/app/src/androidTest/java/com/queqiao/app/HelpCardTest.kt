package com.queqiao.app

import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.ClipboardManager
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.text.AnnotatedString
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class HelpCardTest {
    @get:Rule
    val rule = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun forwardedInvitationFillsEitherFieldWithoutConnecting() {
        val clipboard = object : ClipboardManager {
            private var value: AnnotatedString? = null
            override fun getText() = value
            override fun setText(annotatedString: AnnotatedString) { value = annotatedString }
        }
        val attempts = mutableListOf<Pair<String, String>>()
        rule.setContent {
            CompositionLocalProvider(LocalClipboardManager provides clipboard) {
                HelpCard(false) { id, code -> attempts.add(id to code) }
            }
        }
        val id = rule.onNodeWithTag("help_id")
        val code = rule.onNodeWithTag("help_code")
        for (field in listOf(id, code)) {
            id.performTextClearance()
            code.performTextClearance()
            id.performTextInput("999")
            code.performTextInput("OLD")
            clipboard.setText(AnnotatedString("请帮忙\n帮助 ID：123 456 789\n验证码：k7q2-m9xd\n谢谢"))
            field.performClick().performSemanticsAction(SemanticsActions.PasteText)
            id.assertTextContains("123456789")
            code.assertTextContains("K7Q2M9XD")
        }
        rule.runOnIdle { assertEquals(0, attempts.size) }
        rule.onNodeWithTag("help_connect").performClick()
        rule.runOnIdle { assertEquals(listOf("123456789" to "K7Q2M9XD"), attempts) }
    }
}
