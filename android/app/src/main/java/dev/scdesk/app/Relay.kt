package dev.scdesk.app

import okhttp3.Call
import okhttp3.ConnectionSpec
import okhttp3.EventListener
import okhttp3.Handshake
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Proxy
import okhttp3.Protocol
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.TlsVersion
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** The relay of the sync (server/src/index.js): a WebSocket per channel; what goes through is sealed (Crypto). */
const val RELAY = "https://sc-desk-standby-production.up.railway.app"
const val PAGE_RELAY = "https://sc-desk-entry.pages.dev"
const val LEGACY_RELAY = "https://sc-desk-sync.sc-desk-sync.workers.dev"
const val STANDBY_RELAY = RELAY
private val internetRelays=listOf(RELAY,PAGE_RELAY,LEGACY_RELAY)
private val relayHosts=internetRelays.map {java.net.URI(it).host}.toSet()
@Volatile private var lastHealthyRelay:String?=null
@Volatile private var lastHealthyDirect=true

val http: OkHttpClient by lazy {
    OkHttpClient.Builder()
        .eventListener(object : EventListener() {
            val t0 = System.nanoTime()
            fun log(m: String) { android.util.Log.i("SCDesk", "net +${(System.nanoTime() - t0) / 1_000_000}ms $m") }
            override fun dnsStart(call: Call, domainName: String) = log("dns $domainName")
            override fun dnsEnd(call: Call, domainName: String, inetAddressList: List<InetAddress>) = log("dns ok ${inetAddressList.size}")
            override fun connectStart(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy) = log("connect $inetSocketAddress")
            override fun secureConnectStart(call: Call) = log("tls start")
            override fun secureConnectEnd(call: Call, handshake: Handshake?) = log("tls ok ${handshake?.tlsVersion}")
            override fun connectFailed(call: Call, inetSocketAddress: InetSocketAddress, proxy: Proxy, protocol: Protocol?, ioe: IOException) = log("connect FAILED ${ioe.message}")
            override fun responseHeadersStart(call: Call) = log("headers")
            override fun callFailed(call: Call, ioe: IOException) = log("call FAILED ${ioe.javaClass.simpleName} ${ioe.message}")
        })
        // through the local proxy that cuts the TLS greeting (Bypass.kt): the provider hangs the plain one
        // through the server of the VPN subscription when one is picked (Tunnel.kt), else through the proxy that cuts the greeting
        .proxySelector(object : java.net.ProxySelector() {
            override fun select(uri: java.net.URI?): List<java.net.Proxy> {
                val configured=if(Tunnel.port!=0)Proxy(Proxy.Type.SOCKS,InetSocketAddress("127.0.0.1",Tunnel.port)) else Proxy(Proxy.Type.HTTP,InetSocketAddress("127.0.0.1",Bypass.port()))
                return if(uri?.host in relayHosts)listOf(Proxy.NO_PROXY,configured) else listOf(configured)
            }

            override fun connectFailed(uri: java.net.URI?, sa: java.net.SocketAddress?, ioe: java.io.IOException?) {}
        })
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .pingInterval(25, TimeUnit.SECONDS)
        .build()
}

// The relay is independent of the music transport. Try its normal TLS route
// first; a broken local music proxy must not leave QR pairing silently stuck.
private val relayDirect by lazy { http.newBuilder().proxy(Proxy.NO_PROXY).connectTimeout(4,TimeUnit.SECONDS).build() }
private fun relayConfigured():OkHttpClient {
    val proxy=if(Tunnel.port!=0)Proxy(Proxy.Type.SOCKS,InetSocketAddress("127.0.0.1",Tunnel.port)) else Proxy(Proxy.Type.HTTP,InetSocketAddress("127.0.0.1",Bypass.port()))
    return http.newBuilder().proxy(proxy).connectTimeout(4,TimeUnit.SECONDS).build()
}

/**
 * One channel. It reconnects by itself while it is open, hands every readable message to [onMessage]
 * and keeps what is sent while the link is down (a few, the newest) until it is back.
 */
class Channel(
    private val chan: String,
    private val key: ByteArray,
    private val onMessage: (JSONObject) -> Unit,
    private val onUp: () -> Unit = {},
    private val base: String = RELAY,
    private val onState: (String) -> Unit = {},
) {
    private val open = AtomicBoolean(false)
    private var ws: WebSocket? = null
    private val waiting = RelayOutbox()
    private var backoff = 800L
    private var connected = false
    private var generation = 0L
    private var route = 0
    private val cursor=RelayCursor()
    private val endpoints=if(base in internetRelays)internetRelays.sortedByDescending {it==lastHealthyRelay} else listOf(base)
    private val routes=RelayRoutes(endpoints,lastHealthyDirect)
    private fun now()=System.nanoTime()/1_000_000

    @Synchronized
    fun start() {
        if (open.getAndSet(true)) return
        connect()
    }

    @Synchronized private fun connect() {
        if (!open.get()) return
        val attempt=++generation
        val (endpoint,direct)=routes.at(route)
        var backlog=0;var more=false
        fun current()=synchronized(this@Channel){open.get()&&generation==attempt}
        onState("Соединяемся с сервером подключения…")
        val url = endpoint.replaceFirst("https://", "wss://").replaceFirst("http://", "ws://").trimEnd('/') + "/ch/$chan?since=${cursor.since}"
        ws = (if(direct) relayDirect else relayConfigured()).newWebSocket(Request.Builder().url(url).build(), object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { android.util.Log.i("SCDesk", "relay: open ${response.code}") }
            override fun onMessage(webSocket: WebSocket, text: String) {
                if(!current())return
                val w = try { JSONObject(text) } catch (e: Exception) { return }
                android.util.Log.i("SCDesk", "relay: ${w.optString("t")}")
                when (w.optString("t")) {
                    "hello" -> {
                        if(cursor.begin(w.optString("epoch"))){down(attempt,false);webSocket.close(1000,null);return}
                        more=w.optBoolean("more")
                        backoff = 800
                        synchronized(this@Channel) {
                            if(!current())return
                            connected = true
                            lastHealthyRelay=endpoint
                            lastHealthyDirect=direct
                            for(frame in waiting.pending(now()))webSocket.send(frame.wire)
                        }
                        onUp()
                    }
                    "msg" -> {
                        synchronized(this@Channel){cursor.received(w.optLong("seq"),w.optBoolean("keep"))}
                        val plain = Crypto.open(key, chan, w.optString("blob"))
                        if(plain!=null){waiting.acknowledge(w.optString("id"),w.optString("blob"));try {onMessage(JSONObject(String(plain,Charsets.UTF_8)))}catch(_:Exception){}}
                        if(w.optBoolean("keep")&&more&&++backlog>=500){down(attempt,false);webSocket.close(1000,null)}
                    }
                }
            }

            override fun onClosing(webSocket: WebSocket,code:Int,reason:String){webSocket.close(code,null);down(attempt)}
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = down(attempt)
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                android.util.Log.w("SCDesk", "relay: ${t.javaClass.simpleName}: ${t.message}")
                if(current())onState("Нет связи с сервером подключения. Повторяем другим маршрутом…")
                down(attempt)
            }
        })
        Thread {
            Thread.sleep(6_000)
            val socket=synchronized(this@Channel){if(current()&&!connected)ws else null}
            if(socket!=null){onState("Сервер подключения не ответил. Повторяем…");down(attempt);socket.cancel()}
        }.apply {isDaemon=true}.start()
    }

    @Synchronized private fun down(attempt:Long,advanceRoute:Boolean=true) {
        if(!open.get()||generation!=attempt)return
        connected=false
        val retry=++generation
        if(advanceRoute)++route
        val wait=if(advanceRoute&&route>=routes.size)backoff else 0;backoff=if(wait>0)(backoff*2).coerceAtMost(8000) else backoff
        Thread {Thread.sleep(wait);synchronized(this@Channel){if(open.get()&&generation==retry)connect()}}.apply {isDaemon=true}.start()
    }

    @Synchronized
    fun send(msg: JSONObject) {
        val blob=Crypto.seal(key,chan,msg.toString().toByteArray(Charsets.UTF_8))
        val frame=waiting.add(blob,msg.optString("t"),msg.optString("dev"),now()) ?: return
        if(connected)ws?.send(frame.wire)
    }

    @Synchronized fun close() {
        if (!open.getAndSet(false)) return
        ++generation;connected=false;waiting.clear()
        ws?.close(1000, null)
        ws = null
    }
}
