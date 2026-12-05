package dev.scdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File

class ArtistBansTest {
    @Test fun sharedFingerprintMatchesRust() {
        val j = JSONObject(File("../../shared-tests/artist-bans.json").readText())
        val records = ArtistBans.read(j.getJSONArray("records"))
        assertEquals(j.getString("digest"), ArtistBans.fingerprint(records))
        assertEquals(j.getString("digest"), ArtistBans.fingerprint(records.reversed()))
    }
    @Test fun offlineUnbanSurvivesRestartAndAnOldPeer() {
        val pc = ArtistBans("pc", legacy = mapOf(7L to "Артист 🎵"))
        val old = pc.snapshot()
        val phone = ArtistBans("phone"); phone.merge(old)
        val removed = pc.set(7, null, false)
        phone.merge(listOf(removed)); phone.merge(old)
        val restored = ArtistBans("phone", phone.json())
        restored.merge(old)
        assertFalse(restored.snapshot().single().blocked)
        assertEquals(pc.digest(), restored.digest())
        val again = restored.set(7, null, true)
        assertTrue(again.revision > removed.revision)
        pc.merge(listOf(again)); assertEquals(pc.digest(), restored.digest())
    }
    @Test fun concurrentChangesConvergeAndBadPacketsAreAtomic() {
        val pc = ArtistBans("pc"); val phone = ArtistBans("phone")
        val a = pc.set(1, "name", true); val b = phone.set(1, "name", false)
        pc.merge(listOf(b)); phone.merge(listOf(a)); assertEquals(pc.snapshot(), phone.snapshot())
        val before = pc.snapshot()
        runCatching { pc.merge(listOf(a.copy(id=2), a.copy(device="bad actor"))) }.onSuccess { fail("invalid packet accepted") }
        assertEquals(before, pc.snapshot())
    }
    @Test fun clearRetainsRemovalRecordsAndEmojiNamesFitTheProtocol() {
        val phone = ArtistBans("phone"); phone.set(1, "🎵".repeat(300), true)
        assertEquals(1024, phone.snapshot().single().name.toByteArray(Charsets.UTF_8).size)
        phone.clear(); assertFalse(phone.snapshot().single().blocked)
    }
}
