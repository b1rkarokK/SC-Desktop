package dev.scdesk.app

import java.net.URI
import java.net.URLDecoder
import org.json.JSONObject
import java.util.Base64

/**
 * The code the computer shows: scdesk://pair?c=<channel>&k=<key, base64url>[&m=login].
 * With `m=login` the computer has no account and asks this phone for its own ([take]).
 */
class PairCode(val chan: String, val key: ByteArray, val take: Boolean = false,val lan:List<java.net.InetSocketAddress> = emptyList()) {
    companion object {
        fun parse(text: String): PairCode? = try {
            val u = URI(text.trim())
            val query=u.rawQuery?.split('&')?.map {it.substringBefore('=') to URLDecoder.decode(it.substringAfter('=',""),"UTF-8")} ?: emptyList()
            fun value(name:String)=query.singleOrNull {it.first==name}?.second
            val c=value("c");val k=value("k")
            if (u.scheme != "scdesk" || u.host != "pair" || u.userInfo!=null || u.port!=-1 || c==null || !Regex("[A-Za-z0-9_-]{16,64}").matches(c) || k.isNullOrEmpty()) null
            else PairCode(c, Base64.getUrlDecoder().decode(k), value("m") == "login",value("a")?.split(',')?.take(4)?.mapNotNull(::lanEndpoint) ?: emptyList()).takeIf { it.key.size == 32 }
        } catch (e: Exception) {
            null
        }
        private fun lanEndpoint(raw:String):java.net.InetSocketAddress? {
            val m=Regex("(\\d{1,3})\\.(\\d{1,3})\\.(\\d{1,3})\\.(\\d{1,3}):(\\d{1,5})").matchEntire(raw) ?: return null
            val p=m.groupValues.drop(1).map {it.toInt()};if(p.take(4).any {it !in 0..255}||p[4] !in 1..65535)return null
            if(!(p[0]==10||p[0]==192&&p[1]==168||p[0]==172&&p[1] in 16..31))return null
            return java.net.InetSocketAddress(java.net.InetAddress.getByAddress(p.take(4).map {it.toByte()}.toByteArray()),p[4])
        }
    }
}

/**
 * Joins the pairing channel, says hello and waits for the computer's answer (after its owner allows it): the login
 * of the account and the key of the permanent link. Saved into [store].
 */
class Pairing(private val store: Store, private val code: PairCode, private val progress: (String) -> Unit = {}, private val done: (Result<Unit>) -> Unit) {
    private var channel: Channel? = null
    private var local:LanPairChannel? = null
    @Volatile private var localReady=false
    @Volatile private var internetReady=false
    private val startedAt=System.nanoTime()
    @Volatile private var finished = false
    @Volatile private var relayReady = false
    @Volatile private var awaitingApproval = false

    fun start() {
        // the computer asks for an account: this phone has to have one to give
        if (code.take && !store.signedIn) {
            finish(Result.failure(IllegalStateException("На телефоне ещё нет входа. Сначала войдите в SoundCloud, потом отсканируйте код.")))
            return
        }
        android.util.Log.i("SCDesk", "pairing: joining ${code.chan}")
        val ch = Channel(code.chan, code.key, { m -> handle(m) }, onUp = { internetReady=true;relayReady=true;local?.close();local=null;localReady=false;progress("Связь через интернет установлена. Ожидаем ответ компьютера…");hello() },onState={internetReady=false;startLocalIfNeeded();if(!finished&&!awaitingApproval&&!localReady)progress(it)})
        channel = ch
        ch.start()
        if(code.lan.isNotEmpty())Thread{Thread.sleep(30_000);startLocalIfNeeded()}.apply{isDaemon=true}.start()
        // the computer waits five minutes; so do we, a little less
        Thread {
            // The QR can be scanned before the PC's relay subscription is up.
            // Hello is not retained by the relay; retry it until an answer arrives.
            // The PC deduplicates the request while its confirmation is open.
            repeat(80) { attempt ->
                Thread.sleep(3_000)
                if(finished) return@Thread
                if(attempt>=14&&!relayReady){finish(Result.failure(IllegalStateException("Нет связи с сервером подключения. Проверьте интернет на телефоне и повторите сканирование.")));return@Thread}
                if(attempt>=24&&!awaitingApproval){finish(Result.failure(IllegalStateException("Сервер доступен, но компьютер не ответил. Создайте новый QR-код в открытом SC Desk на ПК.")));return@Thread}
                hello()
            }
            if (!finished) finish(Result.failure(IllegalStateException("Компьютер не ответил. Нажмите «Подключить телефон» на компьютере ещё раз.")))
        }.apply { isDaemon = true }.start()
    }

    private fun hello() {
        android.util.Log.i("SCDesk", "pairing: hello sent")
        if (finished) return
        if (code.take) {
            // the computer waits for the account: it asks its owner before it takes it
            send(
                JSONObject().put("t", "account").put("dev", store.deviceId).put("name", store.deviceName)
                    .put("creds", JSONObject().put("client_id", store.clientId).put("oauth_token", store.oauthToken).put("stream_token", store.streamToken.ifEmpty { null }))
                    .put("me", JSONObject().put("id", store.userId).put("username", store.userName)),
            )
        } else {
            send(JSONObject().put("t", "hello").put("dev", store.deviceId).put("name", store.deviceName))
        }
    }
    @Synchronized private fun startLocalIfNeeded(){
        if(finished||internetReady||local!=null||code.lan.isEmpty()||(System.nanoTime()-startedAt)/1_000_000<30_000)return
        local=LanPairChannel(code,::handle,{localReady=true;relayReady=true;if(!internetReady)progress("Интернет недоступен. ПК найден по запасному локальному Wi-Fi…");hello()},{localReady=false})
        local?.start()
    }
    private fun send(message:JSONObject){if(internetReady)channel?.send(message)else if(local?.send(message)!=true)channel?.send(message)}

    private fun handle(m: JSONObject) {
        if(finished) return
        if(m.optString("phone")==store.deviceId && m.optString("t")=="pending") {awaitingApproval=true;progress("Компьютер получил запрос. Подтвердите подключение в SC Desk на ПК…");return}
        if(m.optString("phone")==store.deviceId && m.optString("t")=="denied") {finish(Result.failure(IllegalStateException("Подключение отклонено на компьютере")));return}
        if (m.optString("t") != "link" || m.optString("phone") != store.deviceId || finished) return
        try {
            val link = m.getJSONObject("link")
            val pc = m.getJSONObject("pc")
            // the computer gave the account (a phone without one); a phone that gave its own gets only the link back
            if (m.has("creds")) {
                val creds = m.getJSONObject("creds")
                val me = m.getJSONObject("me")
                store.clientId = creds.getString("client_id")
                store.oauthToken = creds.getString("oauth_token")
                store.streamToken = if (creds.isNull("stream_token")) "" else creds.optString("stream_token", "")
                store.userId = me.getLong("id")
                store.userName = me.optString("username")
            }
            store.linkKey = link.getString("key")
            store.pcDev = pc.getString("dev")
            store.pcName = pc.optString("name")
            store.linkChan = link.getString("chan")
            send(JSONObject().put("t","paired").put("dev",store.deviceId))
            finish(Result.success(Unit))
        } catch (e: Exception) {
            finish(Result.failure(e))
        }
    }

    @Synchronized private fun finish(r: Result<Unit>) {
        if (finished) return
        finished = true
        channel?.close()
        local?.close()
        done(r)
    }

    fun cancel() {
        finished = true
        channel?.close()
        local?.close()
    }
}
