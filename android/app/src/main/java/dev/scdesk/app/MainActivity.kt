package dev.scdesk.app

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.mutableStateOf
import androidx.core.content.ContextCompat

class MainActivity : ComponentActivity() {
    /** a pairing link the phone was opened with (the camera of the system found the QR) */
    private val pairLink = mutableStateOf<String?>(null)

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        android.util.Log.i("SCDesk", "new intent: ${intent.data?.scheme}://${intent.data?.host}")
        pairLink.value = intent.data?.toString()
        diagnoseRelay(intent)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // the notification of the player needs this on Android 13 and later
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            registerForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { }.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        val app = application as App
        diagnoseRelay(intent)
        pairLink.value = intent?.data?.toString()
        setContent { SCTheme { Root(app, pairLink.value) } }
    }

    override fun onStart() {
        super.onStart()
        (application as App).link.setForeground(true)
    }

    private fun diagnoseRelay(intent:android.content.Intent?) {
        if(!BuildConfig.DEBUG||intent?.getBooleanExtra("diagnoseRelay",false)!=true)return
        val probeBase=if(intent.getBooleanExtra("probeStandby",false))STANDBY_RELAY else RELAY
        val target=if(probeBase==STANDBY_RELAY)"standby" else "main"
        kotlin.concurrent.thread(isDaemon=true,name="relay-health") {
            for((direct,compatible) in listOf(true to false,true to true,false to false,false to true)) {
                val route=(if(direct)"direct" else "configured")+(if(compatible)"-tls12" else "")
                val start=System.nanoTime()
                var phase="start"
                try {
                    val builder=http.newBuilder().connectTimeout(3,java.util.concurrent.TimeUnit.SECONDS).readTimeout(6,java.util.concurrent.TimeUnit.SECONDS).callTimeout(10,java.util.concurrent.TimeUnit.SECONDS)
                        .eventListener(object:okhttp3.EventListener(){
                            override fun dnsStart(call:okhttp3.Call,domainName:String){phase="dns"}
                            override fun connectStart(call:okhttp3.Call,address:java.net.InetSocketAddress,proxy:java.net.Proxy){phase="tcp:${address.address?.hostAddress}"}
                            override fun secureConnectStart(call:okhttp3.Call){phase="tls"}
                            override fun secureConnectEnd(call:okhttp3.Call,handshake:okhttp3.Handshake?){phase="http:${handshake?.tlsVersion}"}
                        })
                    if(direct)builder.proxy(java.net.Proxy.NO_PROXY)
                    if(compatible)builder.connectionSpecs(listOf(okhttp3.ConnectionSpec.Builder(okhttp3.ConnectionSpec.MODERN_TLS).tlsVersions(okhttp3.TlsVersion.TLS_1_2).build()))
                        .protocols(listOf(okhttp3.Protocol.HTTP_1_1)).dns(object:okhttp3.Dns{override fun lookup(hostname:String)=okhttp3.Dns.SYSTEM.lookup(hostname).sortedBy {it is java.net.Inet6Address}})
                    builder.build().newCall(okhttp3.Request.Builder().url("$probeBase/health").build()).execute().use {r->
                        android.util.Log.i("SCDesk","relay health target=$target route=$route status=${r.code} ms=${(System.nanoTime()-start)/1000000}")
                    }
                }catch(e:Exception){android.util.Log.w("SCDesk","relay health target=$target route=$route phase=$phase error=${e.javaClass.simpleName} ms=${(System.nanoTime()-start)/1000000}")}
            }
            if(target=="standby"){
                lateinit var probe:Channel
                probe=Channel("pr-"+java.util.UUID.randomUUID().toString().replace("-",""),Crypto.randomKey(),{},onUp={android.util.Log.i("SCDesk","relay probe: WebSocket ready via internet");probe.close()},base=STANDBY_RELAY)
                probe.start();Thread.sleep(12_000);probe.close()
            }
        }
    }

    override fun onStop() {
        (application as App).link.setForeground(false)
        super.onStop()
    }
}
