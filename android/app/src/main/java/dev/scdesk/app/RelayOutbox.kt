package dev.scdesk.app

import java.util.UUID
import org.json.JSONObject

/** Unacknowledged encrypted frames. Transient commands expire before they can
 * unexpectedly execute after a long disconnect; state replaces older state. */
class RelayOutbox {
    data class Frame(val id:String,val blob:String,val wire:String,val at:Long,val ttl:Long,val replace:String?)
    private val frames=linkedMapOf<String,Frame>()
    @Synchronized fun add(blob:String,type:String,device:String,now:Long):Frame? {
        expire(now)
        val replace=if(type in setOf("pres","st"))"$type:$device" else null
        if(replace!=null)frames.entries.removeAll {it.value.replace==replace}
        val id=UUID.randomUUID().toString()
        val wire=JSONObject().put("t","send").put("blob",blob).put("keep",false).put("id",id).put("dedupe",true).toString()
        if(wire.length>400*1024)return null
        val frame=Frame(id,blob,wire,now,if(type in setOf("cmd","rpc","xfer","pull"))6000 else 30000,replace)
        frames[id]=frame
        while(frames.size>20||frames.values.sumOf {it.wire.length}>512*1024)frames.remove(frames.keys.first())
        return frame
    }
    @Synchronized fun acknowledge(id:String,blob:String){if(frames[id]?.blob==blob)frames.remove(id)}
    @Synchronized fun pending(now:Long):List<Frame>{expire(now);return frames.values.toList()}
    @Synchronized fun clear(){frames.clear()}
    private fun expire(now:Long){frames.entries.removeAll {now-it.value.at>=it.value.ttl}}
}
