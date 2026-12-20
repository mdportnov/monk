package com.mdportnov.monk.shared.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.mdportnov.monk.shared.i18n.strings

/**
 * The one shape every question in Monk takes: a sheet from the bottom with a title, what will
 * happen, and full-width buttons — the action on top, the way back under it. No system dialogs:
 * they cannot be styled, their buttons are small text and they sit in the middle of the screen.
 *
 * [destructive] paints the action in the error colour. [secondary] is a third, quieter action,
 * such as "Delete" in an editor. [content] goes between the body and the buttons.
 */
@Composable
fun ActionSheet(
    title: String,
    onDismiss: () -> Unit,
    confirmText: String,
    onConfirm: () -> Unit,
    body: String? = null,
    notes: List<String> = emptyList(),
    destructive: Boolean = false,
    confirmEnabled: Boolean = true,
    secondary: Pair<String, () -> Unit>? = null,
    showActions: Boolean = true,
    /** null leaves the action alone, for a sheet that only tells something. */
    dismissText: String? = strings.cancel,
    content: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val haptics = rememberHaptics()
    MonkSheet(onDismiss = onDismiss) { hide ->
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 16.dp).navigationBarsPadding(),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text(title, style = MaterialTheme.typography.headlineSmall)
            if (body != null) Text(body, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            notes.forEach { Hint(it) }
            content?.invoke(this)
            if (showActions) Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = { if (destructive) haptics.confirm() else haptics.select(); onConfirm(); hide() },
                    enabled = confirmEnabled,
                    modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
                    colors = if (destructive) {
                        ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error, contentColor = MaterialTheme.colorScheme.onError)
                    } else {
                        ButtonDefaults.buttonColors()
                    },
                ) { Text(confirmText, maxLines = 1) }
                if (dismissText != null) {
                    OutlinedButton(onClick = { hide() }, modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp)) { Text(dismissText, maxLines = 1) }
                }
                if (secondary != null) {
                    TextButton(onClick = { secondary.second(); hide() }, modifier = Modifier.fillMaxWidth()) {
                        Text(secondary.first, color = MaterialTheme.colorScheme.error)
                    }
                }
            }
        }
    }
}

/** A dial picker laid into a sheet that is already open, for editors whose times are one field among others. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun InlineTimePicker(minuteOfDay: Int, doneText: String, onDone: (Int) -> Unit) {
    val state = rememberTimePickerState(initialHour = minuteOfDay / 60, initialMinute = minuteOfDay % 60, is24Hour = true)
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { TimePicker(state = state) }
        Button(onClick = { onDone(state.hour * 60 + state.minute) }, modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)) { Text(doneText) }
    }
}
