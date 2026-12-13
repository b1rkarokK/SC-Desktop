package dev.scdesk.app

import org.junit.Assert.assertEquals
import org.junit.Test

class RelayRoutesTest {
    @Test fun failedDirectTriesSameServerViaAlternateTransportBeforeBlockedProviders() {
        val r=RelayRoutes(listOf("reachable","blocked-a","blocked-b"),true)
        assertEquals("reachable" to true,r.at(0))
        assertEquals("reachable" to false,r.at(1))
        assertEquals("blocked-a" to true,r.at(2))
        assertEquals(r.at(0),r.at(6))
    }
    @Test fun reconnectPrefersPreviouslyWorkingTransport() {
        val r=RelayRoutes(listOf("healthy","backup"),false)
        assertEquals("healthy" to false,r.at(0))
        assertEquals("healthy" to true,r.at(1))
        assertEquals("backup" to false,r.at(2))
    }
}
