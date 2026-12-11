package dev.scdesk.app
import org.json.JSONObject
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
object TrackSources {
    fun external(id: Long) = id >= (1L shl 48) && id < (2L shl 48)
    fun artist(id: Long) = id >= (2L shl 48) && id < (3L shl 48)
    fun identity(provider: String, source: String, namespace: Long = 1): Long {
        val hash = MessageDigest.getInstance("SHA-256").digest("$provider/$source".toByteArray(Charsets.UTF_8))
        var suffix = 0L
        for (i in 0 until 6) suffix = (suffix shl 8) or (hash[i].toLong() and 255)
        return (namespace shl 48) or suffix
    }
    private val seen = ConcurrentHashMap<Long, Track>()
    fun remember(t: Track): Track {
        if (external(t.id) && t.origin != null && runCatching { CatalogApi.source(t) }.isSuccess) {
            if (seen.size >= 3000 && !seen.containsKey(t.id)) seen.keys.firstOrNull()?.let { seen.remove(it) }
            seen.compute(t.id) { _,old ->
                if(old!=null && CatalogApi.source(old)!=CatalogApi.source(t)) old else t
            }
        }
        return t
    }
    fun get(id: Long): Track? = seen[id]
    fun all(): List<Track> = seen.values.toList()
}
fun JSONObject.withTrackSource(t: Track): JSONObject = apply {
    put("origin", t.origin?.let(::JSONObject)); put("quality", t.quality?.let(::JSONObject))
    put("permalink", t.permalink); put("genre", t.genre); put("user_id", t.artistId)
}
fun trackWire(t: Track): JSONObject = JSONObject().put("id", t.id).put("title", t.title).put("artist", t.artist)
    .put("dur", t.durationMs).put("art", t.artwork).put("words", t.words).withTrackSource(t)
fun trackFromWire(j: JSONObject): Track = TrackSources.remember(Track(j.optLong("id"), j.optString("title"), j.optString("artist"),
    j.optLong("dur", j.optLong("duration", j.optLong("duration_ms"))), j.optString("art", j.optString("artwork_url")).takeIf { it.isNotEmpty() && it != "null" },
    j.optLong("user_id", j.optLong("artistId")), j.optString("words"), j.optJSONObject("origin")?.toString(), j.optJSONObject("quality")?.toString(),
    j.optString("permalink", j.optString("permalink_url")).takeIf { it.isNotEmpty() && it != "null" },j.optString("genre").takeIf { it.isNotEmpty() && it != "null" }))
