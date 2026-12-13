package dev.scdesk.app

import java.net.URI
import java.net.URLDecoder
import org.json.JSONObject
import org.json.JSONTokener

data class LoginCandidate(val token: String, val clientId: String? = null)
object LoginSession {
    private fun token(value: String?):String? {
        val raw=value?.trim() ?: return null
        val normalized=when {
            raw.startsWith("{")->runCatching {val j=JSONObject(raw);listOf("access_token","oauth_token","oauthToken").firstNotNullOfOrNull {k->j.optString(k).takeIf {it.isNotBlank()&&it!="null"}}}.getOrNull() ?: return null
            raw.startsWith('"')->runCatching {JSONTokener(raw).nextValue() as? String}.getOrNull() ?: return null
            else->raw
        }.trim().removePrefix("OAuth ").removePrefix("Bearer ")
        return normalized.takeIf {it.length in 8..4096&&it!="undefined"&&it.all {c->c.code in 33..126&&c !in "\"\\;{}"}}
    }
    private fun host(url: String)=runCatching { URI(url).takeIf { it.scheme=="https" && it.userInfo==null }?.host?.lowercase() }.getOrNull()
    fun soundCloudPage(url: String)=host(url) in setOf("soundcloud.com","www.soundcloud.com","secure.soundcloud.com","m.soundcloud.com")
    fun cookie(cookies: String?): LoginCandidate? {
        val raw=cookies?.split(';')?.firstNotNullOfOrNull { part -> part.trim().takeIf { it.substringBefore('=')=="oauth_token" }?.substringAfter('=',"") } ?: return null
        return runCatching { val decoded=URLDecoder.decode(raw.replace("+","%2B"),"UTF-8");val value=if(decoded.startsWith('"')) JSONTokener(decoded).nextValue() as? String else decoded;token(value)?.let(::LoginCandidate) }.getOrNull()
    }
    fun request(url: String, headers: Map<String,String>): LoginCandidate? {
        if(host(url) !in setOf("api-v2.soundcloud.com","api.soundcloud.com")) return null
        val auth=headers.entries.firstOrNull { it.key.equals("authorization",true) }?.value ?: return null
        val parts=auth.trim().split(Regex("\\s+"),limit=2)
        if(parts.size!=2 || parts[0].lowercase() !in setOf("oauth","bearer")) return null
        val credential=token(parts[1]) ?: return null
        val client=runCatching { URI(url).rawQuery?.split('&')?.firstOrNull { it.substringBefore('=')=="client_id" }?.substringAfter('=')?.takeIf { Regex("[A-Za-z0-9]{20,64}").matches(it) } }.getOrNull()
        return LoginCandidate(credential,client)
    }
    fun storage(url: String, result: String): LoginCandidate? {
        if(!soundCloudPage(url)) return null
        return runCatching {
            val decoded=JSONTokener(result).nextValue() as? String ?: return null
            val j=JSONObject(decoded)
            listOf("oauth_token","oauthToken","access_token").firstNotNullOfOrNull { key -> token(j.optString(key).takeIf { it!="null" }) }?.let(::LoginCandidate)
        }.getOrNull()
    }
    // Checks the executing origin too, because a popup can navigate between
    // scheduling evaluateJavascript and its execution. No JS bridge is exposed.
    const val STORAGE_SCRIPT="""(function(){if(!['soundcloud.com','www.soundcloud.com','secure.soundcloud.com','m.soundcloud.com'].includes(location.hostname)||location.protocol!=='https:')return null;var o={};for(var k of ['oauth_token','oauthToken','access_token']){for(var s of [localStorage,sessionStorage]){var v=s.getItem(k);if(v){try{var p=JSON.parse(v);if(typeof p==='string')v=p;}catch(e){}o[k]=v;break;}}}return JSON.stringify(o);})()"""
}
