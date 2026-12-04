package dev.scdesk.app

import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.RandomAccessFile
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/** A checkpoint commits whole HLS segments. An interrupted segment is discarded on reopen. */
class DownloadParts(private val file: File, private val fingerprint: String, val total: Int) {
    private val checkpoint = File(file.path + ".json")
    var completed: Int = 0
        private set
    var bytes: Long = 0
        private set

    init {
        runCatching {
            val j = JSONObject(checkpoint.readText())
            if (j.getString("fingerprint") == fingerprint && j.getInt("total") == total) {
                val size = j.getLong("bytes"); val count = j.getInt("completed")
                if (size in 0..file.length() && count in 0..total) { bytes = size; completed = count }
            }
        }
        RandomAccessFile(file, "rw").use { it.setLength(bytes) }
    }

    fun append(input: InputStream, expected: Long, beforeWrite: (Int) -> Unit) {
        require(completed < total)
        val previous = bytes
        try {
            RandomAccessFile(file, "rw").use { out ->
                out.seek(previous)
                val buffer = ByteArray(64 * 1024)
                var received = 0L
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    if (n == 0) continue
                    beforeWrite(n)
                    out.write(buffer, 0, n); received += n
                }
                if (received == 0L || (expected >= 0 && received != expected)) throw IOException("Неполный фрагмент трека: повторите загрузку")
                out.fd.sync()
                val nextBytes = previous + received
                val tmp = File(checkpoint.path + ".tmp")
                java.io.FileOutputStream(tmp).use { stream ->
                    stream.write(JSONObject().put("fingerprint", fingerprint).put("total", total).put("completed", completed + 1).put("bytes", nextBytes).toString().toByteArray())
                    stream.fd.sync()
                }
                replace(tmp, checkpoint)
                bytes = nextBytes; completed++
            }
        } catch (e: Exception) {
            RandomAccessFile(file, "rw").use { it.setLength(previous) }
            throw e
        }
    }

    fun finish(target: File) {
        check(completed == total && bytes > 0)
        replace(file, target)
        checkpoint.delete()
    }

    private fun replace(from: File, to: File) {
        try { Files.move(from.toPath(), to.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING) }
        catch (_: java.nio.file.AtomicMoveNotSupportedException) { Files.move(from.toPath(), to.toPath(), StandardCopyOption.REPLACE_EXISTING) }
    }
}
