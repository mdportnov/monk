package com.mdportnov.monk.shared

import com.mdportnov.monk.shared.model.AppDayStats
import com.mdportnov.monk.shared.model.DayStats
import com.mdportnov.monk.shared.model.Stats
import com.mdportnov.monk.shared.model.PeriodKind
import com.mdportnov.monk.shared.model.Periods
import kotlinx.datetime.LocalDate
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class PeriodsTest {
    private val wednesday = LocalDate.parse("2026-12-16")

    private fun day(date: String, intercepted: Int, away: Int, opened: Int) = DayStats(date, intercepted, away, opened)

    @Test
    fun weeksRunMondayToSunday() {
        assertEquals("2026-12-14", Periods.dates(PeriodKind.WEEK, wednesday, 0).first())
        assertEquals("2026-12-20", Periods.dates(PeriodKind.WEEK, wednesday, 0).last())
        assertEquals("2026-12-07", Periods.dates(PeriodKind.WEEK, wednesday, 1).first())
        assertEquals("2026-12-14", Periods.dates(PeriodKind.WEEK, LocalDate.parse("2026-12-20"), 0).first())
        assertEquals("2026-12-21", Periods.dates(PeriodKind.WEEK, LocalDate.parse("2026-12-21"), 0).first())
    }

    @Test
    fun aWeekInProgressIsComparedWithTheSameWeekdaysBefore() {
        val stats = Stats(
            listOf(
                day("2026-12-07", 10, 2, 8),
                day("2026-12-09", 10, 4, 6),
                day("2026-12-11", 30, 0, 30),
                day("2026-12-14", 8, 4, 4),
                day("2026-12-16", 6, 3, 3),
            ),
        )
        val c = Periods.compare(stats, PeriodKind.WEEK, wednesday, 0)
        assertEquals(14, c.current.intercepted)
        assertEquals(20, c.previous.intercepted)
        assertEquals(-6, c.interceptedDelta)
        assertEquals(50, c.current.walkAwayPercent)
        assertEquals(30, c.previous.walkAwayPercent)
        assertEquals(20, c.walkAwayDelta)

        val full = Periods.compare(stats, PeriodKind.WEEK, wednesday, 1)
        assertEquals(50, full.current.intercepted)
        assertEquals(0, full.previous.intercepted)
        assertNull(full.walkAwayDelta)
    }

    @Test
    fun historyIsNewestFirstAndIgnoresTheFuture() {
        val stats = Stats(listOf(day("2026-12-14", 4, 1, 3), day("2026-12-07", 2, 2, 0)))
        val weeks = Periods.history(stats, PeriodKind.WEEK, wednesday, 3)
        assertEquals(listOf(0, 1, 2), weeks.map { it.offset })
        assertEquals(listOf(4, 2, 0), weeks.map { it.intercepted })
        assertNull(weeks[2].walkAwayPercent)
    }

    @Test
    fun oneAppsWeeksCountOnlyThatApp() {
        val insta = "com.instagram.android"
        val yt = "com.google.android.youtube"
        val stats = Stats(
            listOf(
                DayStats("2026-12-14", 5, 2, 3, mapOf(insta to AppDayStats(3, 2, 1), yt to AppDayStats(2, 0, 2))),
                DayStats("2026-12-08", 4, 0, 4, mapOf(yt to AppDayStats(4, 0, 4))),
            ),
        )
        val only = stats.forApp(insta)
        assertEquals(3, Periods.summary(only, PeriodKind.WEEK, wednesday, 0).intercepted)
        assertEquals(0, Periods.summary(only, PeriodKind.WEEK, wednesday, 1).intercepted)
        assertEquals(listOf(yt, insta), stats.appsOnRecord())
    }

    @Test
    fun monthsRunFirstToLastAndCompareTheSameDays() {
        assertEquals("2026-12-01", Periods.dates(PeriodKind.MONTH, wednesday, 0).first())
        assertEquals("2026-12-31", Periods.dates(PeriodKind.MONTH, wednesday, 0).last())
        assertEquals("2026-02-28", Periods.dates(PeriodKind.MONTH, wednesday, 10).last())
        assertEquals("2025-12-01", Periods.dates(PeriodKind.MONTH, wednesday, 12).first())
        val stats = Stats(listOf(day("2026-11-10", 6, 3, 3), day("2026-11-20", 50, 0, 50), day("2026-12-02", 4, 3, 1)))
        val c = Periods.compare(stats, PeriodKind.MONTH, wednesday, 0)
        assertEquals(4, c.current.intercepted)
        assertEquals(6, c.previous.intercepted)
        assertEquals(25, c.walkAwayDelta)
        assertEquals(56, Periods.compare(stats, PeriodKind.MONTH, wednesday, 1).current.intercepted)
    }
}
