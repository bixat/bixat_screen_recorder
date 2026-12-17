package com.bixat.screen_recorder

/**
 * The pauses of one recording, as intervals in microseconds on the
 * `System.nanoTime()` clock: the clock of the virtual display's frames and of
 * the audio timestamps. The capture keeps running while paused; samples from
 * inside a pause are dropped and later ones move back by the time paused, so
 * the file has no gap. Thread-safe.
 */
internal class PauseClock {
    /** `[start, end]`, oldest first; `end` is [OPEN] while the pause goes on. */
    private val intervals = ArrayList<LongArray>()

    companion object {
        private const val OPEN = Long.MAX_VALUE

        fun nowUs(): Long = System.nanoTime() / 1000
    }

    @get:Synchronized
    val isPaused: Boolean
        get() = intervals.lastOrNull()?.let { it[1] == OPEN } ?: false

    /** Starts a pause at [nowUs]. False when already paused. */
    @Synchronized
    fun pause(nowUs: Long = nowUs()): Boolean {
        if (isPaused) return false
        intervals.add(longArrayOf(nowUs, OPEN))
        return true
    }

    /** Ends the current pause at [nowUs]. False when not paused. */
    @Synchronized
    fun resume(nowUs: Long = nowUs()): Boolean {
        val last = intervals.lastOrNull() ?: return false
        if (last[1] != OPEN) return false
        last[1] = maxOf(nowUs, last[0])
        return true
    }

    /** Whether something captured at [tUs] falls in a pause. */
    @Synchronized
    fun isPausedAt(tUs: Long): Boolean = intervals.any { tUs >= it[0] && tUs < it[1] }

    /** Microseconds spent paused before [tUs]. */
    @Synchronized
    fun pausedBefore(tUs: Long): Long =
        intervals.sumOf { (minOf(it[1], tUs) - it[0]).coerceAtLeast(0) }
}
