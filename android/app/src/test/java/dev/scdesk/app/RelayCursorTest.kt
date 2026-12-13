package dev.scdesk.app
import org.junit.Assert.*
import org.junit.Test
class RelayCursorTest {
    @Test fun gateway_aliases_share_the_existing_cursor(){val c=RelayCursor(42);assertFalse(c.begin(""));c.received(50,true);assertFalse(c.begin("cf-main"));assertEquals(50L,c.since);c.received(0,false);assertEquals(50L,c.since)}
    @Test fun independent_backend_replays_from_the_start(){val c=RelayCursor(900);c.begin("cf-main");assertTrue(c.begin("standby-new"));assertEquals(0L,c.since);c.received(3,true);assertFalse(c.begin("standby-new"));assertEquals(3L,c.since)}
}
