package dev.scdesk.app

import android.content.Context
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** A track kept on the phone for the offline: its file and what to show about it. */
data class Saved(val track: Track, val file: String, val size: Long, val at: Long)

/**
 * «Скачанное»: a track is saved the way the computer does it (src-tauri/src/downloads.rs): the pieces of its HLS stream
 * one after another into one file, which plays as it is. A track that is saved plays from the file: no net, no stream
 * address. The files and the list live in the app's own folder; the limit is the user's.
 */
object Downloads {
    private val saved = ConcurrentHashMap<Long, Saved>()
    private val running = ConcurrentHashMap.newKeySet<Long>()
    data class Active(val track: Track, val fraction: Float)
    private val active = MutableStateFlow<Map<Long, Active>>(emptyMap())
    val activeDownloads = active.asStateFlow()
    data class Job(val track: Track, val fraction: Float = 0f, val status: String = "paused", val note: String? = null)
    private val pending = MutableStateFlow<Map<Long, Job>>(emptyMap())
    val pendingDownloads = pending.asStateFlow()
    private val paused = ConcurrentHashMap.newKeySet<Long>()
    private val calls = ConcurrentHashMap<Long, okhttp3.Call>()
    private val downloadLock = Any()
    private var root: File? = null
    private var queueFile: android.util.AtomicFile? = null
    @Volatile private var loaded = false

    private fun dir(ctx: Context) = File(ctx.filesDir, "dl").also { it.mkdirs() }

    /** reads the list (once) and forgets the files that are gone */
    @Synchronized
    fun load(ctx: Context, store: Store) {
        if (loaded) return
        loaded = true
        root = dir(ctx)
        queueFile = android.util.AtomicFile(File(ctx.filesDir, "download-queue-v1.json"))
        try {
            val a = JSONArray(store.downloads)
            for (i in 0 until a.length()) {
                val o = a.getJSONObject(i)
                val f = File(o.getString("f"))
                if (!f.isFile || f.length() == 0L) continue
                val t = o.optJSONObject("track")?.let(::trackFromWire) ?: Track(o.getLong("i"), o.optString("t"), o.optString("a"), o.optLong("d"), o.optString("c").ifEmpty { null })
                saved[t.id] = Saved(t, f.absolutePath, f.length(), o.optLong("at"))
            }
        } catch (e: Exception) {
            // an unreadable list: nothing is kept
        }
        persist(store)
        runCatching {
            val a = JSONArray(queueFile!!.openRead().bufferedReader().use { it.readText() })
            val jobs = LinkedHashMap<Long, Job>()
            for (i in 0 until minOf(a.length(), 20_000)) {
                val j = a.getJSONObject(i)
                val t = trackFromWire(j)
                if (t.id > 0 && localFile(t.id) == null) {
                    val completed = listOf("mp3", "m4a", "flac", "wav", "ogg").map { File(dir(ctx), "${t.id}.$it") }.firstOrNull { it.isFile && it.length() > 0 }
                    if (completed != null) saved[t.id] = Saved(t, completed.absolutePath, completed.length(), System.currentTimeMillis())
                    else jobs[t.id] = Job(t, j.optDouble("fraction").toFloat().coerceIn(0f, 1f), "paused", "Можно продолжить загрузку")
                }
            }
            pending.value = jobs
            persist(store)
        }
    }

    private fun persist(store: Store) {
        val a = JSONArray()
        saved.values.sortedBy { it.at }.forEach {
            a.put(JSONObject().put("track",trackWire(it.track)).put("i", it.track.id).put("t", it.track.title).put("a", it.track.artist).put("c", it.track.artwork ?: "").put("d", it.track.durationMs).put("f", it.file).put("at", it.at))
        }
        store.downloads = a.toString()
    }

    fun localFile(id: Long): File? = saved[id]?.let { File(it.file) }?.takeIf { it.isFile && it.length() > 0L }
    fun all(): List<Saved> = saved.values.sortedByDescending { it.at }
    fun usedBytes(): Long = root?.listFiles()?.filter { it.isFile && it.extension in listOf("mp3","m4a","flac","wav","ogg","part") }?.sumOf { it.length() } ?: saved.values.sumOf { it.size }
    fun limitBytes(store: Store): Long = store.downloadLimitGb * 1024L * 1024L * 1024L

    /** Whether this track is a mp3 (no init piece in its playlist) is told by the file's name. */
    fun mimeOf(f: File) = when(f.extension) { "flac" -> "audio/flac"; "wav" -> "audio/wav"; "ogg" -> "audio/ogg"; "mp3" -> "audio/mpeg"; else -> "audio/mp4" }

    /** Metadata is durable before the first network request. */
    private fun persistQueue() = synchronized(pending) {
        val a = JSONArray()
        pending.value.values.forEach { job -> val t = job.track
            a.put(trackWire(t).put("fraction", job.fraction))
        }
        val target = queueFile ?: return@synchronized
        var out: java.io.FileOutputStream? = null
        try { out = target.startWrite(); out.write(a.toString().toByteArray()); target.finishWrite(out) }
        catch (e: Exception) { target.failWrite(out); android.util.Log.w("SCDesk", "Download queue could not be saved", e) }
    }

    fun pause(id: Long) {
        paused.add(id); calls[id]?.cancel()
        pending.update { jobs -> jobs[id]?.let { jobs + (id to it.copy(status = "paused", note = "На паузе")) } ?: jobs }
        persistQueue()
    }

    fun resume(app: App, t: Track) {
        app.appScope.launch {
            // Let the cancelled response unwind before starting a fresh request.
            while (t.id in running) kotlinx.coroutines.delay(50)
            paused.remove(t.id)
            runCatching { save(app, app, t) }
        }
    }

    fun discard(app: App, id: Long) {
        pause(id)
        app.appScope.launch { synchronized(downloadLock) {
            listOf("$id.part", "$id.part.json", "$id.part.json.tmp").forEach { File(dir(app), it).delete() }
            pending.update { it - id }; persistQueue()
            paused.remove(id)
        } }
    }

    fun save(ctx: Context, app: App, t: Track, progress: (Float) -> Unit = {}) {
        if (!running.add(t.id)) return
        pending.update { it + (t.id to Job(t, it[t.id]?.fraction ?: 0f, "queued")) }; persistQueue()
        try {
          synchronized(downloadLock) {
            if (localFile(t.id) != null) { pending.update { it - t.id }; persistQueue(); return }
            fun checkPaused() { if (t.id in paused) throw IOException("Загрузка на паузе") }
            fun checkSpace(n: Int) { checkPaused(); if (usedBytes() + n > limitBytes(app.store)) throw IOException("Место для скачанного кончилось: лимит ${app.store.downloadLimitGb} ГБ") }
            checkPaused()
            if (app.store.downloadWifiOnly && !onWifi(ctx)) throw IOException("Ожидание Wi-Fi: подключитесь или измените настройки скачивания")
            active.update { it + (t.id to Active(t, 0f)) }
            pending.update { it + (t.id to Job(t, it[t.id]?.fraction ?: 0f, "running")) }
            if(TrackSources.external(t.id)) {
                val media=CatalogApi.resolve(t,true)
                val partFile=File(dir(ctx),"${t.id}.part")
                val partial=DownloadParts(partFile,"original-v1:${media.track.origin}",1)
                var previous=-1
                if(partial.completed==0) {
                    val call=http.newCall(Request.Builder().url(media.url).header("User-Agent",USER_AGENT).build()); calls[t.id]=call
                    try { call.execute().use { r ->
                        if(!r.isSuccessful) throw IOException("Источник музыки: ${r.code}")
                        val body=r.body ?: throw IOException("Пустой трек")
                        val total=body.contentLength(); if(total>512L*1024*1024) throw IOException("Оригинал больше 512 МБ")
                        var received=0L
                        body.byteStream().use { input -> partial.append(input,total) { n ->
                            checkSpace(n); received+=n; if(received>512L*1024*1024) throw IOException("Оригинал больше 512 МБ")
                            val fraction=if(total>0) (received.toDouble()/total).toFloat().coerceIn(0f,0.99f) else 0f
                            val percent=(fraction*100).toInt()
                            if(percent!=previous) { previous=percent; active.update { it+(t.id to Active(media.track,fraction)) }; pending.update { it+(t.id to Job(media.track,fraction,"running")) }; progress(fraction) }
                        } }
                    } } finally { calls.remove(t.id) }
                }
                checkPaused()
                val header=partFile.inputStream().use { input -> ByteArray(64).also { input.read(it) } }
                fun magic(at: Int, s: String)=header.copyOfRange(at,at+s.length).contentEquals(s.toByteArray(Charsets.US_ASCII))
                val ext=when {magic(0,"fLaC")->"flac"; magic(0,"RIFF")&&magic(8,"WAVE")->"wav";magic(4,"ftyp")->"m4a";magic(0,"OggS")->"ogg";magic(0,"ID3") || (header[0].toInt() and 255==255 && header[1].toInt() and 224==224)->"mp3";else->throw IOException("Формат оригинала пока не поддерживается")}
                val file=File(dir(ctx),"${t.id}.$ext"); partial.finish(file)
                synchronized(this) { saved[t.id]=Saved(media.track,file.absolutePath,file.length(),System.currentTimeMillis()); persist(app.store) }
                pending.update { it-t.id }; persistQueue(); progress(1f)
                return
            }
            val playlistUrl = app.api.hlsUrl(t.id)
            val (text, base) = http.newCall(Request.Builder().url(playlistUrl).header("User-Agent", USER_AGENT).build()).execute().use { r ->
                if (!r.isSuccessful) throw IOException("плейлист ${r.code}")
                val body = r.body ?: throw IOException("пустой плейлист")
                body.string() to r.request.url
            }
            fun abs(u: String) = base.resolve(u)?.toString() ?: u
            var init: String? = null
            val parts = ArrayList<String>()
            for (line in text.lines().map { it.trim() }) {
                if (line.startsWith("#EXT-X-KEY:") && !line.contains("METHOD=NONE")) throw IOException("Защищённый поток нельзя сохранить для офлайна")
                if (line.startsWith("#EXT-X-BYTERANGE:") || line.startsWith("#EXT-X-STREAM-INF:")) throw IOException("Этот формат плейлиста пока нельзя скачать")
                if (line.startsWith("#EXT-X-MAP:")) Regex("URI=\"([^\"]+)\"").find(line)?.let { init = abs(it.groupValues[1]) }
                else if (line.isNotEmpty() && !line.startsWith("#")) parts.add(abs(line))
            }
            if (parts.isEmpty()) throw IOException("в плейлисте нет кусков")
            val f = File(dir(ctx), "${t.id}.${if (init != null) "m4a" else "mp3"}")
            val all = listOfNotNull(init) + parts
            val identity = all.joinToString("\n") { u -> java.net.URI(u).let { "${it.host}${it.path}" } } + "\n" + text.lines().filter { it.startsWith("#EXTINF:") }.joinToString("\n")
            val fingerprint = java.security.MessageDigest.getInstance("SHA-256").digest(identity.toByteArray()).joinToString("") { "%02x".format(it) }
            val partial = DownloadParts(File(dir(ctx), "${t.id}.part"), fingerprint, all.size)
            for (i in partial.completed until all.size) {
                checkPaused()
                val u = all[i]
                var attempt = 0
                while (true) {
                  try {
                    val call = http.newCall(Request.Builder().url(u).header("User-Agent", USER_AGENT).build())
                    calls[t.id] = call
                    call.execute().use { r ->
                        if (!r.isSuccessful) throw IOException("кусок ${r.code}")
                        val body = r.body ?: throw IOException("пустой кусок")
                        body.byteStream().use { partial.append(it, body.contentLength(), ::checkSpace) }
                    }
                    break
                  } catch (e: IOException) {
                    checkPaused()
                    if (++attempt >= 3 || e.message?.contains("лимит") == true) throw e
                    Thread.sleep(500L * attempt)
                  } finally { calls.remove(t.id) }
                }
                val fraction = (i + 1f) / all.size
                active.update { it + (t.id to Active(t, fraction)) }
                pending.update { it + (t.id to Job(t, fraction, "running")) }
                progress(fraction)
            }
            checkPaused()
            partial.finish(f)
            synchronized(this) {
                val size = f.length()
                if (size == 0L) throw IOException("пустой трек")
                saved[t.id] = Saved(t, f.absolutePath, size, System.currentTimeMillis())
                persist(app.store)
            }
            pending.update { it - t.id }; persistQueue()
          }
        } catch (e: Exception) {
            pending.update { jobs -> jobs[t.id]?.let { jobs + (t.id to it.copy(status = if (t.id in paused) "paused" else "error", note = if (t.id in paused) "На паузе" else e.message?.take(160))) } ?: jobs }
            persistQueue()
            throw e
        } finally {
            active.update { it - t.id }
            running.remove(t.id)
        }
    }

    /** How the saving of a whole list goes: [done] of [total], [failed] of them failed; [running] false when it ended; [note] says why it stopped. */
    data class Batch(val done: Int, val total: Int, val failed: Int, val running: Boolean, val note: String? = null)

    val batch = kotlinx.coroutines.flow.MutableStateFlow<Batch?>(null)
    private val batchBusy = java.util.concurrent.atomic.AtomicBoolean(false)
    @Volatile private var stop = false

    fun stopAll() { stop = true; pending.value.keys.forEach(::pause) }
    fun dismissBatch() { if (batch.value?.running != true) batch.value = null }

    private fun onWifi(ctx: Context): Boolean {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) || caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    /** Saves the tracks one after another (blocking, run it off the main thread); what is saved already is skipped. */
    fun saveAll(ctx: Context, app: App, tracks: List<Track>) {
        if (!batchBusy.compareAndSet(false, true)) return
        try {
        if (app.store.downloadWifiOnly && !onWifi(ctx)) {
            batch.value = Batch(0, 0, 0, false, "Нет Wi-Fi. Подключитесь к нему или разрешите мобильную сеть: Настройки, Скачанное.")
            return
        }
        stop = false
        val todo = tracks.filter { localFile(it.id) == null }
        paused.removeAll(todo.map { it.id }.toSet())
        pending.update { jobs -> jobs + todo.associate { it.id to Job(it, jobs[it.id]?.fraction ?: 0f, "queued") } }; persistQueue()
        var done = 0
        var failed = 0
        batch.value = Batch(0, todo.size, 0, true)
        for (t in todo) {
            if (stop) break
            if (t.id !in pending.value) continue
            try {
                save(ctx, app, t)
            } catch (e: Exception) {
                failed++
                // no room left: it is no use to go on
                if (e.message?.contains("лимит") == true) {
                    batch.value = Batch(done, todo.size, failed, false, e.message)
                    return
                }
            }
            done++
            batch.value = Batch(done, todo.size, failed, true)
        }
        batch.value = Batch(done, todo.size, failed, false, if (stop) "Остановлено" else null)
        } finally { batchBusy.set(false) }
    }

    @Synchronized
    fun remove(app: App, id: Long) {
        saved.remove(id)?.let { File(it.file).delete() }
        persist(app.store)
    }
}

fun fmtSize(b: Long): String = if (b >= 1_000_000_000) "%.1f ГБ".format(b / 1e9) else "%.0f МБ".format(b / 1e6)
