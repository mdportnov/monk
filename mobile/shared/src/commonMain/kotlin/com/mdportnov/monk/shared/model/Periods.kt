package com.mdportnov.monk.shared.model

import kotlinx.datetime.DateTimeUnit
import kotlinx.datetime.LocalDate
import kotlinx.datetime.isoDayNumber
import kotlinx.datetime.minus
import kotlinx.datetime.plus

/** A calendar stretch the stats can be read by: Monday-to-Sunday weeks, or months. */
enum class PeriodKind { WEEK, MONTH }

/** One calendar period's pauses. [dates] covers the whole period; days after today count as empty. */
data class PeriodSummary(
    val kind: PeriodKind,
    val offset: Int,
    val dates: List<String>,
    val intercepted: Int,
    val turnedAway: Int,
    val opened: Int,
) {
    val start get() = dates.first()
    val end get() = dates.last()
    /** Share of pauses walked away from, 0–100, or null when there were none. */
    val walkAwayPercent: Int? get() = if (intercepted == 0) null else turnedAway * 100 / intercepted
}

/** A period next to the one before it, over the same days: one in progress meets the other's first days. */
data class PeriodComparison(val current: PeriodSummary, val previous: PeriodSummary) {
    val interceptedDelta get() = current.intercepted - previous.intercepted
    val openedDelta get() = current.opened - previous.opened
    /** Change in walk-away share, percentage points; null if either side had no pauses. */
    val walkAwayDelta: Int? get() = current.walkAwayPercent?.let { now -> previous.walkAwayPercent?.let { now - it } }
}

object Periods {
    /** Days of stats the store keeps: a full year back, plus the month in progress. */
    const val KEPT_DAYS = 400

    /** How far back each kind can go while the stored days still reach. */
    fun maxBack(kind: PeriodKind) = when (kind) {
        PeriodKind.WEEK -> KEPT_DAYS / 7 - 1
        PeriodKind.MONTH -> 12
    }

    fun first(kind: PeriodKind, today: LocalDate, offset: Int): LocalDate = when (kind) {
        PeriodKind.WEEK -> today.minus(today.dayOfWeek.isoDayNumber - 1, DateTimeUnit.DAY).minus(offset * 7, DateTimeUnit.DAY)
        PeriodKind.MONTH -> LocalDate(today.year, today.month, 1).minus(offset, DateTimeUnit.MONTH)
    }

    /** Every date of the period [offset] periods before the one holding [today], oldest first. */
    fun dates(kind: PeriodKind, today: LocalDate, offset: Int): List<String> {
        val start = first(kind, today, offset)
        val length = when (kind) {
            PeriodKind.WEEK -> 7
            PeriodKind.MONTH -> start.plus(1, DateTimeUnit.MONTH).minus(1, DateTimeUnit.DAY).day
        }
        return (0 until length).map { start.plus(it, DateTimeUnit.DAY).toString() }
    }

    fun summary(stats: Stats, kind: PeriodKind, today: LocalDate, offset: Int, daysCounted: Int = Int.MAX_VALUE): PeriodSummary {
        val dates = dates(kind, today, offset)
        val counted = dates.take(daysCounted).filter { it <= today.toString() }.map { stats.day(it) }
        return PeriodSummary(kind, offset, dates, counted.sumOf { it.intercepted }, counted.sumOf { it.turnedAway }, counted.sumOf { it.opened })
    }

    /** The last [count] periods, newest first. */
    fun history(stats: Stats, kind: PeriodKind, today: LocalDate, count: Int): List<PeriodSummary> =
        (0 until count).map { summary(stats, kind, today, it) }

    fun compare(stats: Stats, kind: PeriodKind, today: LocalDate, offset: Int): PeriodComparison {
        val span = if (offset > 0) Int.MAX_VALUE else when (kind) {
            PeriodKind.WEEK -> today.dayOfWeek.isoDayNumber
            PeriodKind.MONTH -> today.day
        }
        return PeriodComparison(summary(stats, kind, today, offset, span), summary(stats, kind, today, offset + 1, span))
    }
}
