package dev.scdesk.app

/** Try the other transport of a reachable server before visiting unavailable providers. */
internal class RelayRoutes(endpoints:List<String>,preferDirect:Boolean) {
    private val routes=endpoints.flatMap { listOf(it to preferDirect,it to !preferDirect) }
    init { require(routes.isNotEmpty()) }
    val size get()=routes.size
    fun at(attempt:Int)=routes[Math.floorMod(attempt,routes.size)]
}
