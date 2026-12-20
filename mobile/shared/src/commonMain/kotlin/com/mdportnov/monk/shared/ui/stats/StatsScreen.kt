package com.mdportnov.monk.shared.ui.stats

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.text.style.TextAlign
import kotlinx.datetime.LocalDate
import kotlinx.datetime.isoDayNumber
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.runtime.mutableIntStateOf
import com.mdportnov.monk.shared.platform.MonkPlatform
import com.mdportnov.monk.shared.data.MonkStore
import com.mdportnov.monk.shared.data.lastDates
import com.mdportnov.monk.shared.data.localMoment
import com.mdportnov.monk.shared.i18n.strings
import com.mdportnov.monk.shared.model.DayStats
import com.mdportnov.monk.shared.model.Intention
import com.mdportnov.monk.shared.model.PeriodComparison
import com.mdportnov.monk.shared.model.PeriodKind
import com.mdportnov.monk.shared.model.PeriodSummary
import com.mdportnov.monk.shared.model.Periods
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.draw.clip
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.FilterChip
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.ui.text.font.FontWeight
import com.mdportnov.monk.shared.platform.AppIcon
import com.mdportnov.monk.shared.ui.components.Counter
import com.mdportnov.monk.shared.ui.components.Hint
import com.mdportnov.monk.shared.ui.components.MonkCard
import com.mdportnov.monk.shared.ui.components.PageHeaderSlot
import com.mdportnov.monk.shared.ui.components.PageTitle
import com.mdportnov.monk.shared.ui.components.Segments
import com.mdportnov.monk.shared.ui.components.SectionTitle

private enum class Range(val days: Int, val kind: PeriodKind? = null) {
    Today(1), Week(7, PeriodKind.WEEK), Month(30, PeriodKind.MONTH), All(Periods.KEPT_DAYS)
}

@Composable
fun StatsScreen(store: MonkStore, platform: MonkPlatform, scrollState: ScrollState, contentPadding: PaddingValues) {
    val s = strings
    val allStats by store.stats.collectAsStateWithLifecycle()
    // null = every app; otherwise every number below is that one app's.
    var appFilter by rememberSaveable { mutableStateOf<String?>(null) }
    val stats = remember(allStats, appFilter) { appFilter?.let { allStats.forApp(it) } ?: allStats }
    val config by store.config.collectAsStateWithLifecycle()
    val permissions by platform.permissions.collectAsStateWithLifecycle()
    var range by rememberSaveable { mutableStateOf(Range.Week) }
    // Calendar weeks or months back from the one holding today; 0 = this one.
    var offset by rememberSaveable { mutableIntStateOf(0) }
    // Bumped on every return to the foreground: usage access is granted on a system page, and
    // the card must flip from opt-in to numbers the moment the user comes back.
    var resumeTick by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        platform.refreshPermissions()
        resumeTick++
        onPauseOrDispose { }
    }
    val today = localMoment().dateIso
    val watchedPackages = remember(config.apps) { config.apps.map { it.packageName }.toSet() }
    val screenTime = rememberScreenTime(
        platform = platform,
        days = if (range == Range.All) 30 else range.days * 2,
        packages = watchedPackages,
        granted = permissions.usageAccessGranted,
        tick = resumeTick to today,
    )
    val todayDate = remember(today) { LocalDate.parse(today) }
    val kind = range.kind
    val dates = remember(range, today, offset) { kind?.let { Periods.dates(it, todayDate, offset) } ?: lastDates(range.days) }
    val comparison = remember(stats, today, range, offset) { kind?.let { Periods.compare(stats, it, todayDate, offset) } }
    val history = remember(stats, today, range) { kind?.let { Periods.history(stats, it, todayDate, if (it == PeriodKind.WEEK) 8 else 12) }.orEmpty() }
    val days = remember(dates, stats) { dates.map { stats.day(it) } }
    val intercepted = days.sumOf { it.intercepted }
    val away = days.sumOf { it.turnedAway }
    val opened = days.sumOf { it.opened }
    val labels = remember(config.apps, config.archivedApps, allStats.labels) { allStats.labels + (config.archivedApps + config.apps).associate { it.packageName to it.label } }

    Column(
        Modifier.fillMaxSize().verticalScroll(scrollState).padding(contentPadding),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        PageHeaderSlot(Modifier.padding(horizontal = 4.dp)) { PageTitle(s.tabStats) }

        Segments(
            options = listOf(Range.Today to s.statsToday, Range.Week to s.statsWeek, Range.Month to s.statsMonth, Range.All to s.statsAllTime),
            selected = range,
        ) { if (it != range) offset = 0; range = it }

        val recorded = remember(allStats) { allStats.appsOnRecord() }
        if (recorded.size > 1 || appFilter != null) AppFilter(recorded, labels, appFilter) { appFilter = it }

        if (kind != null) PeriodNavigator(kind, todayDate, offset) { offset = it }

        MonkCard {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Counter(intercepted, s.intercepted)
                Counter(away, s.turnedAway, MaterialTheme.colorScheme.tertiary)
                Counter(opened, s.opened, MaterialTheme.colorScheme.primary)
            }
            if (intercepted > 0) {
                // The same three colours as the day chart: walked away, opened, and the faint
                // remainder for pauses that have no outcome yet.
                StackedBar(
                    total = intercepted,
                    away = away,
                    opened = opened,
                    awayColor = MaterialTheme.colorScheme.tertiary,
                    openedColor = MaterialTheme.colorScheme.primary,
                    pendingColor = MaterialTheme.colorScheme.secondaryContainer,
                    track = MaterialTheme.colorScheme.surfaceContainerHighest,
                )
                Hint(s.successRate(away * 100 / intercepted))
            } else {
                Hint(s.statsEmpty)
            }
            comparison?.let { PeriodDelta(it) }
            Hint(s.countersHint)
        }

        // Screen time counts back from today, so it only lines up with the week holding today.
        // Screen time counts back from today in 7-day steps: it lines up with this week only.
        if (appFilter == null && (kind == null || (kind == PeriodKind.WEEK && offset == 0))) {
            ScreenTimeSection(platform, store, screenTime, periodDays = range.days, allTime = range == Range.All)
        }

        if (kind != null && history.any { it.intercepted > 0 }) {
            SectionTitle(if (kind == PeriodKind.WEEK) s.byWeek else s.byMonth)
            MonkCard {
                Hint(if (kind == PeriodKind.WEEK) s.byWeekHint else s.byMonthHint)
                PeriodHistory(history, todayDate, offset) { offset = it }
            }
        }

        if (intercepted > 0) {
            if (range != Range.Today) {
                SectionTitle(s.byDay)
                MonkCard {
                    val shown = if (range == Range.All) days.takeLast(30) else days
                    BarChart(shown)
                    if (shown.size <= 14) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                            shown.forEach { d ->
                                val dow = LocalDate.parse(d.date).dayOfWeek.isoDayNumber
                                Text(
                                    s.dayShort[dow - 1].take(if (shown.size > 7) 1 else 2),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    modifier = Modifier.weight(1f),
                                    textAlign = TextAlign.Center,
                                )
                            }
                        }
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Legend(MaterialTheme.colorScheme.tertiary, s.turnedAway)
                        Legend(MaterialTheme.colorScheme.primary, s.opened)
                        Legend(MaterialTheme.colorScheme.secondaryContainer, s.pendingLegend)
                    }
                }
            }

            if (appFilter == null) {
            SectionTitle(s.byApp)
            MonkCard {
                val perApp = remember(stats, dates) { stats.perApp(dates) }
                if (perApp.isEmpty()) Hint(s.noData)
                val max = perApp.maxOfOrNull { it.second.intercepted }?.coerceAtLeast(1) ?: 1
                perApp.forEach { (pkg, a) ->
                    key(pkg) {
                    Row(Modifier.clip(RoundedCornerShape(12.dp)).clickable { appFilter = pkg }, verticalAlignment = Alignment.CenterVertically) {
                        AppIcon(pkg, 32.dp)
                        Spacer(Modifier.size(10.dp))
                        Column(Modifier.weight(1f)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(labels[pkg] ?: pkg, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                                Text(
                                    "${a.turnedAway * 100 / a.intercepted.coerceAtLeast(1)}%",
                                    style = MaterialTheme.typography.titleSmall,
                                    color = MaterialTheme.colorScheme.tertiary,
                                    modifier = Modifier.widthIn(min = 44.dp),
                                    textAlign = TextAlign.End,
                                )
                                Spacer(Modifier.width(8.dp))
                                Text(s.pauses(a.intercepted), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            Spacer(Modifier.height(4.dp))
                            StackedBar(
                                total = max,
                                away = a.turnedAway,
                                opened = a.opened,
                                pending = a.intercepted - a.turnedAway - a.opened,
                                awayColor = MaterialTheme.colorScheme.tertiary,
                                openedColor = MaterialTheme.colorScheme.primary,
                                pendingColor = MaterialTheme.colorScheme.secondaryContainer,
                                track = MaterialTheme.colorScheme.surfaceContainerHighest,
                            )
                        }
                    }
                    }
                }
                if (perApp.isNotEmpty()) Hint(s.byAppHint)
            }

            // Hours are counted for the whole list only.
            SectionTitle(s.byHour)
            MonkCard {
                Hint(s.byHourHint)
                HourChart(remember(stats, dates) { stats.byHour(dates) })
            }
            }

            val reasons = remember(stats, dates) { stats.reasons(dates) }
            if (reasons.isNotEmpty()) {
                SectionTitle(s.reasons)
                MonkCard {
                    Hint(s.reasonsHint)
                    val total = reasons.values.sum().coerceAtLeast(1)
                    Intention.entries
                        .map { it to (reasons[it.name] ?: 0) }
                        .filter { it.second > 0 }
                        .sortedByDescending { it.second }
                        .forEach { (i, n) ->
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(s.intention(i), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                                Text("${n * 100 / total}%", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            LinearProgressIndicator(
                                progress = { n.toFloat() / total },
                                modifier = Modifier.fillMaxWidth(),
                                color = MaterialTheme.colorScheme.primary,
                                trackColor = MaterialTheme.colorScheme.surfaceContainerHighest,
                            )
                        }
                }
            }
        }
    }
}

@Composable
private fun Legend(color: Color, label: String) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Canvas(Modifier.width(10.dp).height(10.dp)) { drawCircle(color) }
        Spacer(Modifier.width(6.dp))
        Text(label, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** Walked away, opened, then the faint pauses without an outcome — the order every stats chart keeps. */
@Composable
private fun StackedBar(
    total: Int,
    away: Int,
    opened: Int,
    awayColor: Color,
    openedColor: Color,
    pendingColor: Color,
    track: Color,
    pending: Int = total - away - opened,
) {
    Canvas(Modifier.fillMaxWidth().height(8.dp)) {
        val r = CornerRadius(4.dp.toPx())
        drawRoundRect(track, Offset.Zero, size, r)
        val t = total.coerceAtLeast(1)
        val wAway = size.width * away / t
        val wOpen = size.width * opened / t
        val wPend = size.width * pending.coerceAtLeast(0) / t
        if (wAway > 0) drawRoundRect(awayColor, Offset.Zero, Size(wAway, size.height), r)
        if (wOpen > 0) drawRoundRect(openedColor, Offset(wAway, 0f), Size(wOpen, size.height), r)
        if (wPend > 0) drawRoundRect(pendingColor, Offset(wAway + wOpen, 0f), Size(wPend, size.height), r)
    }
}

@Composable
private fun BarChart(days: List<DayStats>) {
    val away = MaterialTheme.colorScheme.tertiary
    val opened = MaterialTheme.colorScheme.primary
    val track = MaterialTheme.colorScheme.surfaceContainerHighest
    val pending = MaterialTheme.colorScheme.secondaryContainer
    val max = (days.maxOfOrNull { maxOf(it.intercepted, it.turnedAway + it.opened) } ?: 1).coerceAtLeast(1)
    Canvas(Modifier.fillMaxWidth().height(120.dp)) {
        val gap = 4.dp.toPx()
        val w = (size.width - gap * (days.size - 1)) / days.size
        val r = CornerRadius(3.dp.toPx())
        days.forEachIndexed { i, d ->
            val x = i * (w + gap)
            drawRoundRect(track, Offset(x, 0f), Size(w, size.height), r)
            val hAll = size.height * d.intercepted / max
            if (hAll > 0) drawRoundRect(pending, Offset(x, size.height - hAll), Size(w, hAll), r)
            val hAway = size.height * d.turnedAway / max
            val hOpen = size.height * d.opened / max
            if (hOpen > 0) drawRoundRect(opened, Offset(x, size.height - hOpen), Size(w, hOpen), r)
            if (hAway > 0) drawRoundRect(away, Offset(x, size.height - hOpen - hAway), Size(w, hAway), r)
        }
    }
}

@Composable
private fun HourChart(hours: List<Int>) {
    // A plain count of pauses, not an outcome: neutral, like the "Paused" counter.
    val bar = MaterialTheme.colorScheme.onSurfaceVariant
    val track = MaterialTheme.colorScheme.surfaceContainerHighest
    val label = MaterialTheme.colorScheme.onSurfaceVariant
    val max = (hours.maxOrNull() ?: 1).coerceAtLeast(1)
    Column {
        Canvas(Modifier.fillMaxWidth().height(72.dp)) {
            val gap = 2.dp.toPx()
            val w = (size.width - gap * 23) / 24
            val r = CornerRadius(2.dp.toPx())
            hours.forEachIndexed { h, n ->
                val x = h * (w + gap)
                drawRoundRect(track, Offset(x, 0f), Size(w, size.height), r)
                val hh = size.height * n / max
                if (hh > 0) drawRoundRect(bar, Offset(x, size.height - hh), Size(w, hh), r)
            }
        }
        // One cell per bar so each hour label sits under its own column.
        Row(Modifier.fillMaxWidth()) {
            for (h in 0 until 24) {
                Text(
                    if (h % 6 == 0 || h == 23) h.toString() else "",
                    style = MaterialTheme.typography.labelSmall,
                    color = label,
                    modifier = Modifier.weight(1f),
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                    softWrap = false,
                )
            }
        }
    }
}

@Composable
private fun periodLabel(kind: PeriodKind, today: LocalDate, offset: Int): String {
    val s = strings
    return when {
        kind == PeriodKind.WEEK && offset == 0 -> s.weekThis
        kind == PeriodKind.WEEK && offset == 1 -> s.weekLast
        kind == PeriodKind.MONTH && offset == 0 -> s.monthThis
        kind == PeriodKind.MONTH && offset == 1 -> s.monthLast
        else -> periodName(kind, today, offset)
    }
}

/** "14–20 Dec" for a week; "December 2026" for a month, the year left out when it is this one. */
@Composable
private fun periodName(kind: PeriodKind, today: LocalDate, offset: Int): String {
    val s = strings
    val dates = Periods.dates(kind, today, offset)
    val a = LocalDate.parse(dates.first())
    val b = LocalDate.parse(dates.last())
    return when (kind) {
        PeriodKind.WEEK -> s.weekRange(a.day, a.month.ordinal + 1, b.day, b.month.ordinal + 1)
        PeriodKind.MONTH -> s.monthName(a.month.ordinal + 1, a.year.takeIf { it != today.year })
    }
}

/** "‹  This week · 14–20 Dec  ›": one calendar period at a time, back as far as stats are kept. */
@Composable
private fun PeriodNavigator(kind: PeriodKind, today: LocalDate, offset: Int, onOffset: (Int) -> Unit) {
    val s = strings
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = { onOffset(offset + 1) }, enabled = offset < Periods.maxBack(kind)) {
            Icon(Icons.AutoMirrored.Outlined.KeyboardArrowLeft, s.previousPeriod)
        }
        Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(periodLabel(kind, today, offset), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            if (offset < 2) Text(periodName(kind, today, offset), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        IconButton(onClick = { onOffset(offset - 1) }, enabled = offset > 0) {
            Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, s.nextPeriod)
        }
    }
}

/** Better is green whichever way the number moves: fewer pauses, more walked away, fewer opened. */
@Composable
private fun PeriodDelta(c: PeriodComparison) {
    val s = strings
    if (c.current.intercepted == 0 && c.previous.intercepted == 0) return
    val good = MaterialTheme.colorScheme.tertiary
    val bad = MaterialTheme.colorScheme.error
    val flat = MaterialTheme.colorScheme.onSurfaceVariant
    fun tone(d: Int, lowerIsBetter: Boolean) = when { d == 0 -> flat; (d < 0) == lowerIsBetter -> good; else -> bad }
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(s.vsPrevious(month = c.current.kind == PeriodKind.MONTH, inProgress = c.current.offset == 0), style = MaterialTheme.typography.labelMedium, color = flat)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(s.deltaPauses(c.interceptedDelta), style = MaterialTheme.typography.bodyMedium, color = tone(c.interceptedDelta, lowerIsBetter = true))
            c.walkAwayDelta?.let { Text(s.deltaWalkAway(it), style = MaterialTheme.typography.bodyMedium, color = tone(it, lowerIsBetter = false)) }
            Text(s.deltaOpened(c.openedDelta), style = MaterialTheme.typography.bodyMedium, color = tone(c.openedDelta, lowerIsBetter = true))
        }
    }
}

/** The last periods, newest on top: pauses as a bar, walk-away share on the right; tap to open one. */
@Composable
private fun PeriodHistory(periods: List<PeriodSummary>, today: LocalDate, selected: Int, onSelect: (Int) -> Unit) {
    val s = strings
    val max = periods.maxOf { it.intercepted }.coerceAtLeast(1)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        periods.forEach { p ->
            val on = p.offset == selected
            Column(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(if (on) MaterialTheme.colorScheme.secondaryContainer.copy(alpha = 0.6f) else Color.Transparent)
                    .clickable { onSelect(p.offset) }
                    .padding(horizontal = 8.dp, vertical = 6.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        periodLabel(p.kind, today, p.offset),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                        modifier = Modifier.weight(1f),
                    )
                    Text(s.pauses(p.intercepted), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(
                        p.walkAwayPercent?.let { "$it%" } ?: "—",
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.tertiary,
                        modifier = Modifier.widthIn(min = 52.dp),
                        textAlign = TextAlign.End,
                    )
                }
                StackedBar(
                    total = max,
                    away = p.turnedAway,
                    opened = p.opened,
                    pending = p.intercepted - p.turnedAway - p.opened,
                    awayColor = MaterialTheme.colorScheme.tertiary,
                    openedColor = MaterialTheme.colorScheme.primary,
                    pendingColor = MaterialTheme.colorScheme.secondaryContainer,
                    track = MaterialTheme.colorScheme.surfaceContainerHighest,
                )
            }
        }
    }
}

/** "All apps" and every app with pauses on record; picking one narrows every number on the page. */
@Composable
private fun AppFilter(packages: List<String>, labels: Map<String, String>, selected: String?, onSelect: (String?) -> Unit) {
    val s = strings
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        FilterChip(selected = selected == null, onClick = { onSelect(null) }, label = { Text(s.allApps) })
        (if (selected != null && selected !in packages) listOf(selected) + packages else packages).forEach { pkg ->
            FilterChip(
                selected = selected == pkg,
                onClick = { onSelect(if (selected == pkg) null else pkg) },
                label = { Text(labels[pkg] ?: pkg, maxLines = 1) },
                leadingIcon = { AppIcon(pkg, 18.dp) },
            )
        }
    }
}
