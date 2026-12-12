package dev.scdesk.app

import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.async

/** Anonymous public sources. Track origins contain identities, never arbitrary stream URLs. */
object CatalogApi {
    data class Media(val track: Track, val url: String, val filename: String?)
    private val itemPattern = Regex("[A-Za-z0-9_.-]{1,200}")
    private val audiusPattern = Regex("[A-Za-z0-9]{1,64}")
    private fun text(j: JSONObject, key: String) = j.optString(key).trim().takeIf { it.isNotEmpty() && it != "null" }
    private fun first(j: JSONObject, key: String): String? = j.optJSONArray(key)?.let { a -> (0 until a.length()).firstNotNullOfOrNull { a.optString(it).takeIf { s -> s.isNotBlank() && s != "null" } } } ?: text(j,key)
    private fun flag(j: JSONObject, key: String) = j.optBoolean(key) || j.optString(key) == "1"
    private fun origin(provider: String, id: String, download: Boolean, license: String? = null) = JSONObject()
        .put("reference", JSONObject().put("provider",provider).put("id",id))
        .put("capabilities",JSONObject().put("stream",true).put("download_original",download).put("local_favorite",true))
        .put("license_url",license).toString()

    fun source(t: Track): Pair<String,String> {
        val ref = t.origin?.let(::JSONObject)?.optJSONObject("reference") ?: throw IOException("Нет источника трека")
        val p=ref.optString("provider"); val id=ref.optString("id")
        val valid=when(p) {"audius" -> audiusPattern.matches(id); "archive" -> validArchive(id); else -> false}
        if (!valid || !TrackSources.external(t.id) || TrackSources.identity(p,id)!=t.id) throw IOException("Некорректный источник трека")
        return p to id
    }
    fun validArchive(id: String): Boolean {
        val item=id.substringBefore('/'); val file=id.substringAfter('/',"")
        return itemPattern.matches(item) && item!="." && item!=".." && file.isNotEmpty() && file.toByteArray(Charsets.UTF_8).size<=512 && file.none { it=='\\' || it=='\u0000' || it=='\r' || it=='\n' }
            && file.split('/').none { it.isEmpty() || it=="." || it==".." }
    }
    fun audius(v: JSONObject): Track? {
        val id=text(v,"id")?.takeIf(audiusPattern::matches) ?: return null
        val user=v.optJSONObject("user") ?: return null
        val artistId=text(user,"id")?.takeIf(audiusPattern::matches) ?: return null
        val access=v.optJSONObject("access") ?: return null
        if (!flag(v,"is_streamable") || !flag(v,"is_available") || !access.optBoolean("stream")
            || listOf("is_stream_gated","is_delete","is_unlisted").any { flag(v,it) } || (v.optJSONArray("allowed_api_keys")?.length() ?: 0)>0) return null
        val permalink=text(v,"permalink")?.takeIf { it.startsWith('/') && !it.startsWith("//") } ?: return null
        val downloadable=flag(v,"is_downloadable") && flag(v,"is_original_available") && !flag(v,"is_download_gated") && access.optBoolean("download")
        val duration=v.optLong("duration").takeIf { it in 1..86400 } ?: return null
        val genre=text(v,"genre")
        val artwork=listOf(v.optJSONObject("artwork"),user.optJSONObject("profile_picture")).firstNotNullOfOrNull { images ->
            listOf("480x480","1000x1000","150x150").firstNotNullOfOrNull { size -> images?.let { text(it,size) }?.takeIf { raw ->
                runCatching { val u=raw.toHttpUrl(); u.isHttps && u.username.isEmpty() && u.password.isEmpty() && u.port==443 }.getOrDefault(false)
            } }
        }
        return Track(TrackSources.identity("audius",id),text(v,"title") ?: return null,text(user,"name") ?: text(user,"handle") ?: return null,
            duration*1000,artwork,TrackSources.identity("audius",artistId,2),
            genre ?: "",origin("audius",id,downloadable),null,"https://audius.co$permalink",genre)
    }
    fun archive(item: String, root: JSONObject): List<Track> {
        val m=root.optJSONObject("metadata") ?: return emptyList()
        if (!itemPattern.matches(item) || m.optString("identifier")!=item || m.optString("mediatype")!="audio" || flag(root,"is_dark") || flag(m,"access-restricted-item")) return emptyList()
        val licenses=m.optJSONArray("licenseurl") ?: JSONArray().put(m.optString("licenseurl"))
        val license=(0 until licenses.length()).map { licenses.optString(it) }.firstOrNull { s -> runCatching {
            val u=s.toHttpUrl(); u.host=="creativecommons.org" && u.query==null && u.fragment==null && u.encodedPath.trimEnd('/') in listOf("/publicdomain/zero/1.0","/publicdomain/mark/1.0","/licenses/by/3.0","/licenses/by/4.0")
        }.getOrDefault(false) } ?: return emptyList()
        val artist=first(m,"creator") ?: "Internet Archive"
        val key=if(artist=="Internet Archive") item else artist.lowercase(java.util.Locale.ROOT)
        val hash=java.security.MessageDigest.getInstance("SHA-256").digest(key.toByteArray(Charsets.UTF_8)).take(12).joinToString("") { "%02x".format(it) }
        val artistId=TrackSources.identity("archive","artist-$hash",2)
        val subjects=first(m,"subject")?.lowercase(java.util.Locale.ROOT) ?: ""
        val genre=listOf("ambient","electronic","classical","jazz","rock","hip-hop","techno","house","folk","lofi","pop").firstOrNull(subjects::contains)
        val files=root.optJSONArray("files") ?: return emptyList(); val chosen=linkedMapOf<String,Pair<Int,Track>>()
        for(i in 0 until minOf(files.length(),3000)) {
            val f=files.optJSONObject(i) ?: continue
            if(f.optString("source")!="original" || flag(f,"private")) continue
            val name=text(f,"name") ?: continue; val id="$item/$name"; if(!validArchive(id)) continue
            val rank=when(name.substringAfterLast('.').lowercase()) {"flac"->3;"wav"->2;"mp3"->1;else->continue}
            if(f.optLong("size") !in 1..512L*1024*1024) continue
            val seconds=runCatching { f.get("length").toString().split(':').fold(0.0) { n,p -> n*60+p.toDouble() } }.getOrDefault(0.0)
            if(!seconds.isFinite() || seconds<=0 || seconds>3600) continue
            val title=text(f,"title") ?: name.substringAfterLast('/').substringBeforeLast('.').replace('_',' ')
            val t=Track(TrackSources.identity("archive",id),title,artist,(seconds*1000).toLong(),"https://archive.org/services/img/$item",artistId,genre ?: "",
                origin("archive",id,true,license),null,"https://archive.org/details/$item",genre)
            val titleKey=title.lowercase(java.util.Locale.ROOT)
            if((chosen[titleKey]?.first ?: 0)<rank) chosen[titleKey]=rank to t
        }
        return chosen.values.map { it.second }
    }
    private fun json(url: String): JSONObject {
        val client=http.newBuilder().callTimeout(10,TimeUnit.SECONDS).build()
        return client.newCall(Request.Builder().url(url).header("User-Agent",USER_AGENT).build()).execute().use { r ->
            if(!r.isSuccessful) throw IOException("Источник музыки: ${r.code}")
            val body=r.body ?: throw IOException("Пустой ответ источника")
            if(body.contentLength()>8L*1024*1024) throw IOException("Слишком большой ответ источника")
            val bytes=body.byteStream().use { input ->
                val out=java.io.ByteArrayOutputStream(); val buffer=ByteArray(8192)
                while(out.size()<=8*1024*1024) { val n=input.read(buffer); if(n<0) break; out.write(buffer,0,n) }
                out.toByteArray()
            }
            if(bytes.size>8*1024*1024) throw IOException("Слишком большой ответ источника")
            JSONObject(bytes.toString(Charsets.UTF_8))
        }
    }
    fun resolve(t: Track, original: Boolean = false): Media {
        val (provider,id)=source(t)
        val media=if(provider=="audius") {
            val raw=json("https://api.audius.co/v1/tracks/$id?app_name=SCDesk").getJSONObject("data")
            val fresh=audius(raw) ?: throw IOException("Трек больше не доступен для свободного прослушивания")
            val download=JSONObject(fresh.origin!!).getJSONObject("capabilities").optBoolean("download_original")
            if(original && !download) throw IOException("Автор разрешил только прослушивание")
            Media(fresh,"https://api.audius.co/v1/tracks/$id/${if(original) "download" else "stream"}?app_name=SCDesk",if(original) text(raw,"orig_filename") else null)
        } else {
            val item=id.substringBefore('/'); val file=id.substringAfter('/')
            val fresh=archive(item,json("https://archive.org/metadata/$item")).firstOrNull { it.id==t.id } ?: throw IOException("Файл больше не доступен для свободного прослушивания")
            val url="https://archive.org/download/".toHttpUrl().newBuilder().addPathSegment(item).apply { file.split('/').forEach(::addPathSegment) }.build().toString()
            Media(fresh,url,file)
        }
        TrackSources.remember(media.track); return media
    }
    fun search(query: String, offset: Int = 0, provider: String = "audius"): List<Track> {
        if(provider=="archive") {
            val term=query.trim().replace("\\","\\\\").replace("\"","\\\"")
            if(term.isEmpty()) return emptyList()
            val licenses="licenseurl:(\"http://creativecommons.org/publicdomain/zero/1.0/\" OR \"https://creativecommons.org/publicdomain/zero/1.0/\" OR \"http://creativecommons.org/licenses/by/4.0/\" OR \"https://creativecommons.org/licenses/by/4.0/\")"
            val q="mediatype:audio AND $licenses AND (title:\"$term\" OR creator:\"$term\" OR subject:\"$term\")"
            val url="https://archive.org/advancedsearch.php".toHttpUrl().newBuilder().addQueryParameter("q",q).addQueryParameter("fl[]","identifier")
                .addQueryParameter("rows","3").addQueryParameter("page",(offset/30+1).toString()).addQueryParameter("output","json").build()
            val docs=json(url.toString()).optJSONObject("response")?.optJSONArray("docs") ?: return emptyList()
            return kotlinx.coroutines.runBlocking {
                kotlinx.coroutines.coroutineScope {
                    (0 until minOf(docs.length(),3)).map { i ->
                        async(kotlinx.coroutines.Dispatchers.IO) {
                            val item=docs.getJSONObject(i).optString("identifier")
                            if(!itemPattern.matches(item)) emptyList() else runCatching { archive(item,json("https://archive.org/metadata/$item")) }.getOrDefault(emptyList())
                        }
                    }.flatMap { it.await() }.map(TrackSources::remember)
                }
            }
        }
        require(provider=="audius")
        val url="https://api.audius.co/v1/tracks/search".toHttpUrl().newBuilder().addQueryParameter("query",query.trim()).addQueryParameter("limit","30").addQueryParameter("offset",offset.toString()).addQueryParameter("app_name","SCDesk").build()
        val a=json(url.toString()).optJSONArray("data") ?: return emptyList()
        return (0 until a.length()).mapNotNull { a.optJSONObject(it)?.let(::audius) }.map(TrackSources::remember)
    }
}
