package dev.scdesk.app

import java.net.Socket
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONObject
import kotlin.concurrent.thread

/** Local QR transport. Only sealed frames leave this process; the QR key and
 * desktop confirmation authenticate it exactly like the external relay. */
class LanPairChannel(private val code:PairCode,private val message:(JSONObject)->Unit,private val up:()->Unit,private val down:()->Unit) {
    private val open=AtomicBoolean(true)
    private val writeLock=Any()
    @Volatile private var socket:Socket?=null
    fun start(){thread(isDaemon=true,name="pair-lan"){
        while(open.get()){
            for(endpoint in code.lan){
                if(!open.get())return@thread
                val next=Socket();socket=next
                try{
                    next.tcpNoDelay=true;next.soTimeout=15_000;next.connect(endpoint,1500)
                    android.util.Log.i("SCDesk","pairing: local Wi-Fi connected")
                    up()
                    val input=next.getInputStream().buffered()
                    while(open.get()){
                        val line=java.io.ByteArrayOutputStream()
                        while(true){val b=input.read();if(b<0)throw java.io.EOFException();if(b==10)break;if(line.size()>=65536)throw java.io.IOException("Oversized pairing frame");line.write(b)}
                        val plain=Crypto.open(code.key,code.chan,line.toString("UTF-8")) ?: throw java.io.IOException("Invalid pairing frame")
                        message(JSONObject(String(plain,Charsets.UTF_8)))
                    }
                }catch(_:Exception){}finally{runCatching {next.close()};if(socket===next)socket=null;down()}
            }
            if(open.get())Thread.sleep(1500)
        }
    }}
    fun send(message:JSONObject):Boolean=synchronized(writeLock){
        val target=socket?.takeIf {it.isConnected&&!it.isClosed} ?: return@synchronized false
        try{val frame=Crypto.seal(code.key,code.chan,message.toString().toByteArray(Charsets.UTF_8));val out=target.getOutputStream();out.write((frame+"\n").toByteArray(Charsets.US_ASCII));out.flush();true}catch(_:Exception){runCatching {target.close()};false}
    }
    fun close(){open.set(false);runCatching {socket?.close()}}
}
