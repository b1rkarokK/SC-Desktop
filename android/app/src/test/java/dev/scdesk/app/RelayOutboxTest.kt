package dev.scdesk.app
import org.junit.Assert.*
import org.junit.Test
class RelayOutboxTest {
    @Test fun reconnect_retains_unacknowledged_frames_but_rejects_wrong_ack(){
        val box=RelayOutbox();val frame=box.add("sealed","hello","phone",0)!!
        box.acknowledge(frame.id,"other");assertEquals(1,box.pending(10).size)
        box.acknowledge(frame.id,"sealed");assertTrue(box.pending(20).isEmpty())
    }
    @Test fun old_commands_expire_and_newest_state_replaces_old_state(){
        val box=RelayOutbox();box.add("old","st","phone",0);box.add("new","st","phone",1);box.add("action","cmd","phone",1)
        assertEquals(listOf("new","action"),box.pending(2).map {it.blob})
        assertEquals(listOf("new"),box.pending(6001).map {it.blob})
        assertTrue(box.pending(30001).isEmpty())
    }
    @Test fun pending_queue_is_bounded(){val box=RelayOutbox();repeat(100){box.add("frame-$it","hello","phone",it.toLong())};assertEquals(20,box.pending(100).size)}
}
