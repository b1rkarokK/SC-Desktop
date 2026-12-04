package dev.scdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class PlaybackSessionsTest {
    private fun queue() = SavedQueue(
        listOf(Track(30, "Третий", "A", 90_000, null, 7, "ambient"), Track(10, "Первый", "B", 60_000, "https://example.com/art", 8)),
        1, 12_345, 2, ShuffleMode.SMART, listOf("10", "30"), true, true, 1.25f,
    )

    @Test fun the_exact_order_position_and_metadata_survive_a_restart() {
        assertEquals(queue(), SavedQueue.parse(JSONObject(queue().json().toString())))
    }

    @Test fun a_broken_cursor_is_clamped_to_the_current_track() {
        val json = queue().json().put("index", 999).put("position", Long.MAX_VALUE).put("shuffle", "unknown")
        val restored = SavedQueue.parse(json)!!
        assertEquals(1, restored.index)
        assertEquals(59_999L, restored.position)
        assertEquals(ShuffleMode.OFF, restored.shuffle)
    }

    @Test fun empty_or_invalid_queues_are_not_restored() {
        assertNull(SavedQueue.parse(JSONObject("""{"tracks": []}""")))
        assertNull(SavedQueue.parse(JSONObject("""{"tracks": [{"id": -1}]}""")))
    }
}
