package com.mdportnov.monk.tiles

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.service.quicksettings.TileService
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mdportnov.monk.MonkAccessibilityService
import com.mdportnov.monk.monkGraph
import com.mdportnov.monk.shared.data.nowMillis
import com.mdportnov.monk.shared.i18n.strings
import com.mdportnov.monk.shared.model.ThemeMode
import com.mdportnov.monk.shared.ui.components.ActionSheet
import com.mdportnov.monk.shared.ui.home.BreakSheet
import com.mdportnov.monk.shared.ui.routines.RoutineStartSheet
import com.mdportnov.monk.shared.ui.theme.MonkTheme

/**
 * A see-through window that only holds one of the app's own sheets over whatever was on screen,
 * so a tap on a shade tile gets the same breath and the same buttons as Home rather than a grey
 * system dialog. Closing the sheet closes the window.
 */
class TileSheetActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val kind = intent.getStringExtra(EXTRA_KIND)
        val store = monkGraph.store
        setContent {
            val config by store.config.collectAsStateWithLifecycle()
            val dark = when (config.theme) {
                ThemeMode.DARK -> true
                ThemeMode.LIGHT -> false
                ThemeMode.SYSTEM -> resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
            }
            MonkTheme(darkTheme = dark, dynamicColor = config.dynamicColor, language = config.language) {
                val now = nowMillis()
                when (kind) {
                    KIND_BREAK -> BreakSheet(store, config, now, initial = 15, onDismiss = ::finish)
                    KIND_ROUTINE -> {
                        val routine = intent.getStringExtra(EXTRA_ROUTINE)?.let { config.routine(it) }
                        if (routine == null) finish()
                        else RoutineStartSheet(store, routine, onDismiss = {
                            // The app under a live pause screen must be judged again right away.
                            MonkAccessibilityService.reevaluateForeground()
                            finish()
                        })
                    }
                    else -> ActionSheet(
                        title = intent.getStringExtra(EXTRA_TITLE).orEmpty(),
                        body = intent.getStringExtra(EXTRA_BODY),
                        onDismiss = ::finish,
                        confirmText = strings.gotIt,
                        onConfirm = {},
                        dismissText = null,
                    )
                }
            }
        }
    }

    override fun onPause() {
        super.onPause()
        // Gone the moment it is left: a sheet waiting behind another app would be a surprise later.
        if (!isChangingConfigurations) finish()
    }

    companion object {
        private const val EXTRA_KIND = "kind"
        private const val EXTRA_ROUTINE = "routine"
        private const val EXTRA_TITLE = "title"
        private const val EXTRA_BODY = "body"
        private const val KIND_BREAK = "break"
        private const val KIND_ROUTINE = "routine"
        private const val KIND_INFO = "info"

        fun breakIntent(context: Context) = base(context, KIND_BREAK)
        fun routineIntent(context: Context, routineId: String) = base(context, KIND_ROUTINE).putExtra(EXTRA_ROUTINE, routineId)
        fun infoIntent(context: Context, title: String, body: String) =
            base(context, KIND_INFO).putExtra(EXTRA_TITLE, title).putExtra(EXTRA_BODY, body)

        private fun base(context: Context, kind: String) = Intent(context, TileSheetActivity::class.java)
            .putExtra(EXTRA_KIND, kind)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)

        /** Collapses the shade and opens [intent] over whatever is on screen. */
        @Suppress("DEPRECATION")
        fun TileService.open(intent: Intent) {
            if (Build.VERSION.SDK_INT >= 34) {
                startActivityAndCollapse(PendingIntent.getActivity(this, intent.getStringExtra(EXTRA_KIND).hashCode(), intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
            } else {
                startActivityAndCollapse(intent)
            }
        }
    }
}
