package dev.scdesk.app

import android.content.Context
import android.net.Uri
import android.os.Bundle
import android.util.AtomicFile
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

/** Store metadata and stable ids, never signed stream addresses. Startup always stays paused. */
data class SavedQueue(
    val tracks: List<Track>, val index: Int, val position: Long,
    val repeat: Int, val shuffle: ShuffleMode, val original: List<String>,
    val wave: Boolean, val playing: Boolean, val speed: Float,
) {
    fun json(): JSONObject = JSONObject().put("tracks", JSONArray().also { a -> tracks.forEach { t ->
        a.put(JSONObject().put("id", t.id).put("title", t.title).put("artist", t.artist)
            .put("duration", t.durationMs).put("art", t.artwork).put("artistId", t.artistId).put("words", t.words).withTrackSource(t))
    } }).put("index", index).put("position", position).put("repeat", repeat).put("shuffle", shuffle.name)
        .put("original", JSONArray(original)).put("wave", wave).put("playing", playing).put("speed", speed)

    companion object {
        fun parse(j: JSONObject): SavedQueue? = runCatching {
            val a = j.getJSONArray("tracks")
            require(a.length() in 1..20_000)
            val tracks = (0 until a.length()).map { i -> a.getJSONObject(i).let { t ->
                val id = t.getLong("id"); require(id > 0)
                trackFromWire(t).copy(durationMs=t.optLong("duration").coerceAtLeast(0))
            } }
            val index = j.optInt("index").coerceIn(tracks.indices)
            val duration = tracks[index].durationMs
            val original = j.optJSONArray("original")
            SavedQueue(tracks, index, j.optLong("position").coerceIn(0, if (duration > 0) duration - 1 else 86_400_000),
                j.optInt("repeat").takeIf { it in 0..2 } ?: 0,
                runCatching { ShuffleMode.valueOf(j.optString("shuffle")) }.getOrDefault(ShuffleMode.OFF),
                if (original == null) emptyList() else (0 until minOf(original.length(), 20_000)).map { original.optString(it) },
                j.optBoolean("wave"), j.optBoolean("playing"), j.optDouble("speed", 1.0).toFloat().let { if (it.isFinite()) it.coerceIn(0.5f, 2f) else 1f })
        }.getOrNull()
    }
}

object PlaybackItems {
    fun track(item: MediaItem?): Track? = item?.let {
        val m = it.mediaMetadata
        Track(it.mediaId.toLongOrNull() ?: return null, m.title?.toString().orEmpty(), m.artist?.toString().orEmpty(),
            m.extras?.getLong("dur") ?: 0, m.artworkUri?.toString(), m.extras?.getLong("artistId") ?: 0, m.extras?.getString("words").orEmpty(),
            m.extras?.getString("origin"),m.extras?.getString("quality"),m.extras?.getString("permalink"),m.extras?.getString("genre"))
    }

    fun item(t: Track): MediaItem {
        TrackSources.remember(t)
        val local = Downloads.localFile(t.id)
        return MediaItem.Builder().setMediaId(t.id.toString())
            .setUri(if (local != null) Uri.fromFile(local) else Uri.parse("scdesk://${t.id}").buildUpon().apply { t.origin?.let { appendQueryParameter("origin",it) } }.build())
            .setMimeType(if (local != null) Downloads.mimeOf(local) else if(TrackSources.external(t.id)) null else MimeTypes.APPLICATION_M3U8)
            .setMediaMetadata(MediaMetadata.Builder().setTitle(t.title).setArtist(t.artist)
                .setArtworkUri(t.artwork?.let(Uri::parse))
                .setExtras(Bundle().apply { putLong("dur", t.durationMs); putLong("artistId", t.artistId); putString("words", t.words);putString("origin",t.origin);putString("quality",t.quality);putString("permalink",t.permalink);putString("genre",t.genre) }).build()).build()
    }
}

/** One ordered disk writer, atomic replacements, and a small position checkpoint every five seconds. */
class PlaybackSessions(ctx: Context) {
    private val file = AtomicFile(File(ctx.filesDir, "playback-v1.json"))
    private val cursor = AtomicFile(File(ctx.filesDir, "playback-cursor-v1.json"))
    private val writer = Executors.newSingleThreadExecutor { r -> Thread(r, "SCDesk-session").apply { isDaemon = true } }
    var shuffle = ShuffleMode.OFF
    var original: List<String> = emptyList()
    var wave = false
    var previous: SavedQueue? = null
        private set
    private var revision = 0L
    var restored: SavedQueue? = null
        private set

    init {
        runCatching {
            if (file.baseFile.length() > 32 * 1024 * 1024) return@runCatching
            val root = JSONObject(file.openRead().bufferedReader().use { it.readText() })
            if (root.optInt("version") != 1) return@runCatching
            revision = root.optLong("revision")
            previous = root.optJSONObject("previous")?.let(SavedQueue::parse)
            restored = SavedQueue.parse(root.getJSONObject("current"))
            runCatching {
                val c = JSONObject(cursor.openRead().bufferedReader().use { it.readText() })
                restored?.let { q ->
                    if (c.optLong("revision") == revision && c.optInt("index") == q.index && c.optLong("id") == q.tracks[q.index].id) {
                        val d = q.tracks[q.index].durationMs
                        restored = q.copy(position = c.optLong("position").coerceIn(0, if (d > 0) d - 1 else 86_400_000))
                    }
                }
            }
        }.onFailure { android.util.Log.d("SCDesk", "No saved playback session", it) }
        restored?.let(::applyFlags)
    }

    fun applyFlags(q: SavedQueue) { shuffle = q.shuffle; original = q.original; wave = q.wave }

    fun capture(p: Player): SavedQueue? {
        if (p.mediaItemCount !in 1..20_000 || p.currentMediaItemIndex !in 0 until p.mediaItemCount) return null
        val tracks = (0 until p.mediaItemCount).map { PlaybackItems.track(p.getMediaItemAt(it)) ?: return null }
        return SavedQueue(tracks, p.currentMediaItemIndex, p.currentPosition.coerceAtLeast(0), p.repeatMode,
            shuffle, original, wave, p.playWhenReady, p.playbackParameters.speed)
    }

    fun rememberPrevious(p: Player) { previous = capture(p) }
    fun takePrevious(): SavedQueue? = previous.also { previous = null }

    fun save(p: Player) {
        val current = capture(p) ?: return
        restored = current
        val old = previous
        val rev = ++revision
        writer.execute {
            val root = JSONObject().put("version", 1).put("revision", rev).put("current", current.json()).put("previous", old?.json())
            write(file, root.toString())
        }
    }

    fun saveCursor(p: Player) {
        val id = p.currentMediaItem?.mediaId?.toLongOrNull() ?: return
        val rev = revision; val index = p.currentMediaItemIndex; val pos = p.currentPosition.coerceAtLeast(0)
        writer.execute { write(cursor, JSONObject().put("revision", rev).put("id", id).put("index", index).put("position", pos).toString()) }
    }

    private fun write(target: AtomicFile, text: String) {
        var output: java.io.FileOutputStream? = null
        try {
            output = target.startWrite(); output.write(text.toByteArray(Charsets.UTF_8)); target.finishWrite(output)
        } catch (e: Exception) {
            target.failWrite(output); android.util.Log.w("SCDesk", "Could not save playback session", e)
        }
    }
}
