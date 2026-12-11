package dev.scdesk.app
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
class LoginSessionTest {
    @Test fun cookie_decoding_preserves_plus_and_ignores_other_credentials() {
        assertEquals("test+token-123",LoginSession.cookie("other=abc; oauth_token=test%2Btoken-123; flag=1")!!.token)
        assertEquals("test+token-123",LoginSession.cookie("oauth_token=test+token-123")!!.token)
        assertNull(LoginSession.cookie("google_token=another-token"))
        assertNull(LoginSession.cookie("oauth_token=null"))
    }
    @Test fun only_soundcloud_api_authorization_is_used_and_public_client_id_is_retained() {
        val cid="12345678901234567890123456789012"
        assertEquals(LoginCandidate("test-token-123",cid),LoginSession.request("https://api-v2.soundcloud.com/me?client_id=$cid",mapOf("Authorization" to "OAuth test-token-123")))
        for(url in listOf("https://accounts.google.com/me","https://api-v2.soundcloud.com.evil/me","http://api-v2.soundcloud.com/me","https://user@api-v2.soundcloud.com/me")) assertNull(LoginSession.request(url,mapOf("Authorization" to "OAuth test-token-123")))
        assertNull(LoginSession.request("https://api-v2.soundcloud.com/me",mapOf("Authorization" to "Basic test-token-123")))
    }
    @Test fun webview_storage_result_accepts_only_own_soundcloud_origin() {
        val response=JSONObject.quote(JSONObject().put("oauth_token","test-token-123").toString())
        assertEquals("test-token-123",LoginSession.storage("https://soundcloud.com/you",response)!!.token)
        assertNull(LoginSession.storage("https://accounts.google.com/",response))
        assertNull(LoginSession.storage("https://soundcloud.com.evil/",response))
        assertNull(LoginSession.storage("https://soundcloud.com/","null"))
    }
}
