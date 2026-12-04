package dev.scdesk.app

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files

class DownloadPartsTest {
    private fun inDir(block: (File) -> Unit) {
        val dir = Files.createTempDirectory("scdesk-parts-test").toFile()
        try { block(dir) } finally { dir.deleteRecursively() }
    }

    @Test fun a_restart_discards_an_uncommitted_tail_and_resumes_after_the_last_whole_segment() = inDir { dir ->
        val f = File(dir, "1.part")
        DownloadParts(f, "same", 2).append("first".byteInputStream(), 5) {}
        f.appendText("interrupted-tail")
        val reopened = DownloadParts(f, "same", 2)
        assertEquals(1, reopened.completed); assertEquals("first", f.readText())
        reopened.append("second".byteInputStream(), 6) {}
        val final = File(dir, "1.mp3"); reopened.finish(final)
        assertEquals("firstsecond", final.readText()); assertFalse(f.exists())
    }

    @Test fun a_changed_stream_does_not_mix_old_and_new_audio() = inDir { dir ->
        val f = File(dir, "1.part")
        DownloadParts(f, "old", 2).append("old".byteInputStream(), 3) {}
        val reopened = DownloadParts(f, "new", 2)
        assertEquals(0, reopened.completed); assertEquals(0L, f.length())
    }

    @Test fun a_truncated_response_or_storage_limit_does_not_commit_a_segment() = inDir { dir ->
        val f = File(dir, "1.part")
        val parts = DownloadParts(f, "same", 2)
        parts.append("first".byteInputStream(), 5) {}
        assertThrows(java.io.IOException::class.java) { parts.append("bad".byteInputStream(), 9) {} }
        assertThrows(java.io.IOException::class.java) { parts.append("next".byteInputStream(), 4) { throw java.io.IOException("limit") } }
        assertEquals(1, parts.completed); assertEquals("first", f.readText())
    }
}
