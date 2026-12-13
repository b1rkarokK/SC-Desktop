package dev.scdesk.app

/** Gateway aliases share history; an independent backend has a different epoch. */
class RelayCursor(initialSince:Long=0) {
    var since=initialSince;private set
    private var epoch:String?=null
    fun begin(value:String):Boolean {
        val next=value.ifEmpty {"cf-main"}
        val changed=epoch!=null&&epoch!=next
        epoch=next;if(changed)since=0
        return changed
    }
    fun received(sequence:Long,kept:Boolean){if(kept)since=maxOf(since,sequence)}
}
