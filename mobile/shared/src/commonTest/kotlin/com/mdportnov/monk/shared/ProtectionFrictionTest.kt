package com.mdportnov.monk.shared

import com.mdportnov.monk.shared.data.InMemoryStore
import com.mdportnov.monk.shared.data.MonkStore
import com.mdportnov.monk.shared.data.nowMillis
import com.mdportnov.monk.shared.model.BlockPolicy
import com.mdportnov.monk.shared.model.BlockedApp
import com.mdportnov.monk.shared.model.Decision
import com.mdportnov.monk.shared.model.BuiltInRoutines
import com.mdportnov.monk.shared.model.MonkConfig
import com.mdportnov.monk.shared.model.RoutineRun
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** The friction model: what may weaken protection, when, and what the clock can and cannot do. */
class ProtectionFrictionTest {
    private val insta = BlockedApp("com.instagram.android", "Instagram")
    private val base = MonkConfig(apps = listOf(insta))
    private val now = 10_000_000L
    private val min = 60_000L

    /** The built-in focus routine, running until [until]: what a hand-started session looks like. */
    private fun MonkConfig.withRun(until: Long, startedAt: Long = 0L): MonkConfig {
        val focus = BuiltInRoutines.factory(BuiltInRoutines.FOCUS)!!
        return copy(routines = routines.filter { it.id != focus.id } + focus, run = RoutineRun(focus.id, startedAt, until))
    }

    @Test
    fun breakNeedsProtectionOnAndNoStrongerStateRunning() {
        assertTrue(base.canStartBreak(now))
        assertFalse(base.copy(enabled = false).canStartBreak(now))
        assertFalse(base.copy(strictUntil = now + min).canStartBreak(now))
        assertFalse(base.withRun(now + min).canStartBreak(now))
        assertFalse(base.copy(pausedUntil = now + min).canStartBreak(now))
    }

    @Test
    fun breakCooldownRunsFromTheEndOfTheLastOne() {
        val ended = now - 10 * min
        val ranOut = base.copy(pausedUntil = ended)
        assertEquals(ended + MonkConfig.MIN_COOLDOWN_MS, ranOut.nextBreakAt(now))
        assertFalse(ranOut.canStartBreak(now))
        assertTrue(ranOut.canStartBreak(ended + MonkConfig.MIN_COOLDOWN_MS))

        val cutShort = base.copy(pausedUntil = 0, lastBreakEndedAt = ended)
        assertEquals(ended + MonkConfig.MIN_COOLDOWN_MS, cutShort.nextBreakAt(now))
        assertFalse(cutShort.canStartBreak(now))

        assertEquals(0L, base.nextBreakAt(now))
    }

    @Test
    fun resumingEarlyStartsTheCooldownFromNow() {
        val store = MonkStore(InMemoryStore())
        store.upsertApp(insta)
        val t0 = nowMillis()
        assertTrue(store.pauseProtection(t0 + 15 * min))
        assertTrue(store.config.value.isPaused(t0))
        store.resumeProtection()
        val c = store.config.value
        assertEquals(0L, c.pausedUntil)
        assertTrue(c.lastBreakEndedAt >= t0)
        assertFalse(store.pauseProtection(t0 + 15 * min))
        assertEquals(0L, store.config.value.pausedUntil)
        assertTrue(store.config.value.nextBreakAt(t0) >= t0 + MonkConfig.MIN_COOLDOWN_MS)
    }

    @Test
    fun strictAndARunningRoutineRefuseBreaksAndOffAtTheStore() {
        val strict = MonkStore(InMemoryStore()).apply { upsertApp(insta); enableStrict(nowMillis() + 60 * min) }
        assertFalse(strict.pauseProtection(nowMillis() + 5 * min))
        assertFalse(strict.switchOff(nowMillis() + 60 * 60_000L))
        assertTrue(strict.config.value.enabled)
        assertEquals(0L, strict.config.value.pausedUntil)

        val focus = MonkStore(InMemoryStore()).apply { upsertApp(insta); startRoutine(BuiltInRoutines.FOCUS, nowMillis() + 30 * min) }
        assertFalse(focus.pauseProtection(nowMillis() + 5 * min))
        assertFalse(focus.switchOff(nowMillis() + 60 * 60_000L))
        assertTrue(focus.config.value.enabled)

        val plain = MonkStore(InMemoryStore()).apply { upsertApp(insta) }
        assertTrue(plain.switchOff(nowMillis() + 60 * 60_000L))
        assertFalse(plain.config.value.enabled)
    }

    @Test
    fun strictKeepsAppsOnTheListWhateverTheDoor() {
        val store = MonkStore(InMemoryStore()).apply { upsertApp(insta); enableStrict(nowMillis() + 60 * min) }
        store.removeApp(insta.packageName)
        assertNotNull(store.config.value.app(insta.packageName))
        store.applyPicker(remove = setOf(insta.packageName), add = listOf("com.x" to "X"))
        assertNotNull(store.config.value.app(insta.packageName))
        assertNotNull(store.config.value.app("com.x"))
    }

    @Test
    fun strictOverridesAStrayOffOrBreakInTheConfig() {
        val strict = base.copy(strictUntil = now + 60 * min)
        assertIs<Decision.Intercept>(BlockPolicy.decide(strict.copy(enabled = false), insta.packageName, now, 3, 12 * 60, emptyMap()))
        assertIs<Decision.Intercept>(BlockPolicy.decide(strict.copy(pausedUntil = now + 5 * min), insta.packageName, now, 3, 12 * 60, emptyMap()))
        assertEquals(Decision.Allow, BlockPolicy.decide(base.copy(enabled = false), insta.packageName, now, 3, 12 * 60, emptyMap()))
    }

    @Test
    fun clockJumpsMoveEveryTimerAndLeaveIdleOnesAtZero() {
        val running = base.withRun(now + 30 * min, startedAt = now).copy(
            strictUntil = now + 3 * 60 * min,
            pausedUntil = 0, pauseStartedAt = 0, lastBreakEndedAt = now - 5 * min,
        )
        val forward = running.shifted(2 * 60 * min)
        assertEquals(now + 2 * 60 * min + 30 * min, forward.run?.until)
        assertEquals(now + 2 * 60 * min, forward.run?.startedAt)
        assertEquals(now + 5 * 60 * min, forward.strictUntil)
        assertEquals(now + 2 * 60 * min - 5 * min, forward.lastBreakEndedAt)
        assertEquals(0L, forward.pausedUntil)
        assertEquals(0L, forward.pauseStartedAt)
        // Setting the clock two hours ahead does not end a half-hour session.
        assertNotNull(forward.activeRun(now + 2 * 60 * min))
        assertNull(forward.activeRun(now + 2 * 60 * min + 31 * min))

        // Setting it back does not stretch a break either: it still ends 15 minutes of real time later.
        val onBreak = base.copy(pausedUntil = now + 15 * min, pauseStartedAt = now)
        val back = onBreak.shifted(-60 * min)
        assertTrue(back.isPaused(now - 60 * min + 14 * min))
        assertFalse(back.isPaused(now - 60 * min + 15 * min))
    }

    @Test
    fun storeShiftsAllowancesWithTheConfig() {
        val store = MonkStore(InMemoryStore()).apply { upsertApp(insta) }
        val t0 = nowMillis()
        store.grantAllowance(insta.packageName, 5, now = t0)
        assertTrue(store.startRoutine(BuiltInRoutines.FOCUS, t0 + 30 * min))
        store.grantAllowance(insta.packageName, 5, now = t0)
        store.shiftTimers(60 * min)
        assertEquals(t0 + 65 * min, store.allowances.value[insta.packageName])
        assertEquals(t0 + 90 * min, store.config.value.run?.until)
    }

    @Test
    fun autoCooldownIsAsLongAsTheLastSofteningWithinBounds() {
        fun ranOut(length: Long) = base.copy(pausedUntil = now - min, pauseStartedAt = now - min - length)
        assertEquals(now - min + 15 * min, ranOut(5 * min).nextBreakAt(now))
        assertEquals(now - min + 30 * min, ranOut(30 * min).nextBreakAt(now))
        assertEquals(now - min + 60 * min, ranOut(2 * 60 * min).nextBreakAt(now))
    }

    @Test
    fun aFixedCooldownIsTheOneTheSofteningBeganUnder() {
        val fixed = base.copy(pausedUntil = now - min, pauseStartedAt = now - 6 * min, softeningCooldownMinutes = 60)
        assertEquals(now - min + 60 * min, fixed.nextBreakAt(now))
        // Lowering the setting afterwards does not shorten the wait already owed.
        assertEquals(now - min + 60 * min, fixed.copy(breakCooldownMinutes = 15).nextBreakAt(now))
    }

    @Test
    fun anOffThatRanOutStartsTheSharedCooldown() {
        val off = base.copy(enabled = false, offStartedAt = now - 61 * min, offUntil = now - min)
        assertFalse(off.isOff(now))
        assertEquals(now - min + 60 * min, off.nextBreakAt(now))
        assertFalse(off.canSwitchOff(now))
        val settled = off.normalized(now)
        assertTrue(settled.enabled)
        assertEquals(now - min, settled.lastBreakEndedAt)
        assertEquals(now - min + 60 * min, settled.nextBreakAt(now))
        assertFalse(settled.canStartBreak(now))
        assertTrue(settled.canStartBreak(now - min + 60 * min))
    }

    @Test
    fun switchingOnByHandRecordsTheOffForTheCooldown() {
        val store = MonkStore(InMemoryStore()).apply { upsertApp(insta) }
        val t0 = nowMillis()
        assertTrue(store.switchOff(t0 + 60 * min))
        assertFalse(store.canStartBreak())
        store.switchOn()
        val c = store.config.value
        assertTrue(c.enabled)
        assertTrue(c.lastBreakEndedAt >= t0)
        assertFalse(store.canStartBreak())
        assertFalse(store.switchOff(nowMillis() + 60 * min))
        assertTrue(c.nextBreakAt(nowMillis()) >= t0 + MonkConfig.MIN_COOLDOWN_MS)
    }
}
