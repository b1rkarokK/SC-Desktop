package dev.scdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class CatalogTest {
    private fun audius()=JSONObject("""{"id":"YZv07","title":"Track","duration":45,"permalink":"/artist/song","user":{"id":"DBXOQ","name":"Artist"},"is_streamable":true,"is_available":true,"access":{"stream":true,"download":true},"orig_filename":"claimed.flac"}""")
    private fun archive()=JSONObject("""{"metadata":{"identifier":"test-album","mediatype":"audio","creator":"Artist","licenseurl":"https://creativecommons.org/publicdomain/zero/1.0/","subject":"ambient"},"files":[{"name":"Song.flac","source":"original","size":"4096","length":"03:10"}]}""")

    @Test fun audius_artwork_falls_back_to_other_size_then_artist() {
        val v=audius().put("artwork",JSONObject().put("150x150","https://node.example.org/track.jpg"))
        v.getJSONObject("user").put("profile_picture",JSONObject().put("480x480","https://node.example.org/artist.jpg"))
        assertEquals("https://node.example.org/track.jpg",CatalogApi.audius(v)!!.artwork)
        v.put("artwork",JSONObject.NULL)
        assertEquals("https://node.example.org/artist.jpg",CatalogApi.audius(v)!!.artwork)
    }

    @Test fun public_access_does_not_imply_download_permission_or_lossless_quality() {
        val t=CatalogApi.audius(audius())!!
        assertNull(t.quality)
        assertFalse(JSONObject(t.origin!!).getJSONObject("capabilities").getBoolean("download_original"))
        for(key in listOf("is_stream_gated","is_delete","is_unlisted")) assertNull(CatalogApi.audius(audius().put(key,true)))
        assertNull(CatalogApi.audius(audius().put("access",JSONObject().put("stream",false))))
        val downloadable=audius().put("is_downloadable",true).put("is_original_available",true)
        assertTrue(JSONObject(CatalogApi.audius(downloadable)!!.origin!!).getJSONObject("capabilities").getBoolean("download_original"))
    }
    @Test fun source_identity_and_metadata_survive_pc_wire_and_phone_session_roundtrips() {
        val t=CatalogApi.audius(audius())!!
        assertEquals(t,trackFromWire(JSONObject(trackWire(t).toString())))
        val q=SavedQueue(listOf(t),0,1000,0,ShuffleMode.OFF,emptyList(),false,false,1f)
        assertEquals(q,SavedQueue.parse(JSONObject(q.json().toString())))
        assertEquals("audius" to "YZv07",CatalogApi.source(t))
        assertTrue(runCatching { CatalogApi.source(t.copy(id=t.id+1)) }.isFailure)
    }
    @Test fun archive_accepts_only_safe_public_originals_with_an_explicit_license() {
        val root=archive(); val t=CatalogApi.archive("test-album",root).single()
        assertEquals(190_000L,t.durationMs)
        assertEquals("archive" to "test-album/Song.flac",CatalogApi.source(t))
        assertNull(t.quality)
        assertTrue(CatalogApi.archive("test-album",archive().put("is_dark",true)).isEmpty())
        val bad=archive(); bad.getJSONObject("metadata").put("licenseurl","https://creativecommons.org.evil/licenses/by/4.0/")
        assertTrue(CatalogApi.archive("test-album",bad).isEmpty())
        for(field in listOf("source","name")) {
            val altered=archive(); altered.getJSONArray("files").getJSONObject(0).put(field,if(field=="source") "derivative" else "../Song.flac")
            assertTrue(CatalogApi.archive("test-album",altered).isEmpty())
        }
        assertFalse(CatalogApi.validArchive("../Song.flac"))
        assertFalse(CatalogApi.validArchive("album/folder/../Song.flac"))
    }
}
