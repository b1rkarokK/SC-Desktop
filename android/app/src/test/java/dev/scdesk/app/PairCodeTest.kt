package dev.scdesk.app

import java.util.Base64
import org.junit.Assert.*
import org.junit.Test

class PairCodeTest {
    private val key=Base64.getUrlEncoder().withoutPadding().encodeToString(ByteArray(32){it.toByte()})
    private val url="scdesk://pair?c=pr-0123456789abcdef&k=$key"
    @Test fun desktop_code_preserves_channel_and_key() {
        val code=PairCode.parse(url)!!
        assertEquals("pr-0123456789abcdef",code.chan)
        assertArrayEquals(ByteArray(32){it.toByte()},code.key)
        assertFalse(code.take)
        assertTrue(PairCode.parse("$url&m=login")!!.take)
    }
    @Test fun malformed_codes_fail_before_connecting() {
        for(candidate in listOf(url.replace("pr-0123456789abcdef","short"),"$url&c=pr-anotherchannel",url.replace("scdesk://pair","https://pair"),url.replace("scdesk://pair","scdesk://user@pair"),url.replace(key,"bad-key")))assertNull(candidate,PairCode.parse(candidate))
    }
    @Test fun lan_fallback_accepts_only_private_numeric_endpoints(){
        val code=PairCode.parse("$url&a=192.168.0.5:32000,10.1.2.3:32000,8.8.8.8:443,example.com:443")!!
        assertEquals(2,code.lan.size);assertEquals("192.168.0.5",code.lan[0].address.hostAddress)
        assertTrue(PairCode.parse("$url&a=127.0.0.1:1234,172.32.0.1:1234,192.168.0.999:42")!!.lan.isEmpty())
    }
}
