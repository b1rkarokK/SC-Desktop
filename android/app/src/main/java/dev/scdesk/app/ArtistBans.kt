package dev.scdesk.app

import org.json.JSONArray
import org.json.JSONObject
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.util.TreeMap

data class ArtistBan(val id: Long, val revision: Long, val device: String, val blocked: Boolean, val name: String) {
    fun json(): JSONObject = JSONObject().put("id", id).put("revision", revision).put("device", device).put("blocked", blocked).put("name", name)
    fun valid(): Boolean = id in 1..ArtistBans.MAX_CLOCK && revision in 0..ArtistBans.MAX_CLOCK &&
        device.matches(Regex("[a-zA-Z0-9_-]{1,64}")) && name.toByteArray(Charsets.UTF_8).size <= 1024

    companion object {
        fun read(j: JSONObject): ArtistBan {
            fun integer(key: String): Long {
                val n = j.get(key)
                require(n is Number && n.toDouble().isFinite() && n.toDouble() == n.toLong().toDouble())
                return n.toLong()
            }
            require(j.get("blocked") is Boolean && j.get("device") is String && j.get("name") is String)
            return ArtistBan(integer("id"), integer("revision"), j.getString("device"), j.getBoolean("blocked"), j.getString("name")).also { require(it.valid()) }
        }
    }
}

/** Same logical-clock register and fingerprint as src-tauri/src/artist_bans.rs. */
class ArtistBans(private val device: String, saved: JSONObject? = null, legacy: Map<Long, String> = emptyMap()) {
    private var clock = 0L
    private val records = TreeMap<Long, ArtistBan>()

    init {
        if (saved != null) {
            clock = saved.optLong("clock").coerceIn(0, MAX_CLOCK)
            saved.optJSONArray("records")?.let { a ->
                for (i in 0 until minOf(a.length(), MAX_RECORDS)) {
                    runCatching { ArtistBan.read(a.getJSONObject(i)) }.getOrNull()?.let { records[it.id] = it }
                }
            }
        }
        legacy.forEach { (id, name) ->
            if (id in 1..MAX_CLOCK && id !in records) records[id] = ArtistBan(id, 0, "legacy", true, shortName(name))
        }
        clock = maxOf(clock, records.values.maxOfOrNull { it.revision } ?: 0)
    }

    @Synchronized fun snapshot(): List<ArtistBan> = records.values.toList()
    @Synchronized fun json(): JSONObject = JSONObject().put("clock", clock).put("records", array(snapshot()))

    @Synchronized fun set(id: Long, name: String?, blocked: Boolean): ArtistBan {
        require(id in 1..MAX_CLOCK && clock < MAX_CLOCK)
        check(id in records || records.size < MAX_RECORDS)
        clock++
        val r = ArtistBan(id, clock, device, blocked, shortName(name ?: records[id]?.name ?: ""))
        records[id] = r
        return r
    }

    @Synchronized fun clear(): List<ArtistBan> = records.values.filter { it.blocked }.map { set(it.id, null, false) }

    @Synchronized fun merge(incoming: List<ArtistBan>): List<ArtistBan> {
        require(incoming.size <= CHUNK && incoming.all { it.valid() })
        val next = TreeMap(records)
        val changed = TreeMap<Long, ArtistBan>()
        for (r in incoming) {
            val old = next[r.id]
            if (old == null || compare(r, old) > 0) { next[r.id] = r; changed[r.id] = r }
        }
        check(next.size <= MAX_RECORDS || next.size <= records.size)
        records.clear(); records.putAll(next)
        clock = maxOf(clock, incoming.maxOfOrNull { it.revision } ?: 0)
        return changed.values.toList()
    }

    fun digest(): String = fingerprint(snapshot())

    companion object {
        const val MAX_CLOCK = 9_007_199_254_740_991L
        const val MAX_RECORDS = 10_000
        const val CHUNK = 64
        private fun shortName(name: String): String = name.codePoints().limit(256).toArray().let { String(it, 0, it.size) }
        private fun compare(a: ArtistBan, b: ArtistBan): Int {
            a.revision.compareTo(b.revision).takeIf { it != 0 }?.let { return it }
            a.device.compareTo(b.device).takeIf { it != 0 }?.let { return it }
            a.blocked.compareTo(b.blocked).takeIf { it != 0 }?.let { return it }
            val x = a.name.toByteArray(Charsets.UTF_8); val y = b.name.toByteArray(Charsets.UTF_8)
            for (i in 0 until minOf(x.size, y.size)) ((x[i].toInt() and 255) - (y[i].toInt() and 255)).takeIf { it != 0 }?.let { return it }
            return x.size.compareTo(y.size)
        }
        fun array(records: List<ArtistBan>): JSONArray = JSONArray().also { a -> records.forEach { a.put(it.json()) } }
        fun read(a: JSONArray): List<ArtistBan> {
            require(a.length() <= CHUNK)
            return (0 until a.length()).map { ArtistBan.read(a.getJSONObject(it)) }
        }
        fun fingerprint(records: List<ArtistBan>): String {
            val hash = MessageDigest.getInstance("SHA-256")
            records.sortedBy { it.id }.forEach { r ->
                hash.update(ByteBuffer.allocate(17).putLong(r.id).putLong(r.revision).put(if (r.blocked) 1.toByte() else 0.toByte()).array())
                for (s in listOf(r.device, r.name)) {
                    val bytes = s.toByteArray(Charsets.UTF_8)
                    hash.update(ByteBuffer.allocate(4).putInt(bytes.size).array()); hash.update(bytes)
                }
            }
            return hash.digest().joinToString("") { "%02x".format(it.toInt() and 255) }
        }
    }
}
