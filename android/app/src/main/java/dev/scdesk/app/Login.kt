package dev.scdesk.app

import android.net.Uri
import android.webkit.CookieManager
import android.webkit.WebView
import android.webkit.WebViewClient
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Signing in to SoundCloud here, without the computer: the site's own sign-in page in a window, then the login
 * session is verified before it replaces the saved account. Providers use real
 * child WebViews with window.opener intact. A provider may still reject WebView;
 * the QR path remains available without pretending an external browser can share cookies.
 */
@Composable
fun LoginScreen(app: App, onBack: () -> Unit, onQr: () -> Unit, onDone: () -> Unit) {
    val scope = rememberCoroutineScope()
    var status by remember { mutableStateOf("Войдите в SoundCloud как обычно") }
    var finishing by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    var web by remember { mutableStateOf<WebView?>(null) }
    val popups=remember { mutableStateListOf<WebView>() }
    val tried=remember { mutableMapOf<String,Long>() }

    fun capture(candidate: LoginCandidate) {
        scope.launch {
            if(finishing || System.currentTimeMillis()-(tried[candidate.token] ?: 0)<15_000) return@launch
            tried[candidate.token]=System.currentTimeMillis()
            finishing=true; status="Проверяем вход…"
            try {
                val (client,account)=withContext(Dispatchers.IO) {
                    var verified:Pair<String,Pair<Long,String>>?=null
                    var failure:Exception?=null
                    val clients=listOfNotNull(candidate.clientId,app.store.clientId.takeIf { it.isNotBlank() },FALLBACK_CLIENT_ID).distinct().take(2)
                    for(cid in clients) {try {verified=cid to app.api.loginAccount(candidate.token,cid);break}catch(e:Exception){failure=e}}
                    if(verified==null) {
                        val cid=runCatching { ScApi.discoverClientId() }.getOrNull()
                        if(cid!=null && cid !in clients) verified=cid to app.api.loginAccount(candidate.token,cid)
                    }
                    verified ?: throw (failure ?: java.io.IOException("SoundCloud не подтвердил вход"))
                }
                app.store.clientId=client; app.store.oauthToken=candidate.token
                app.store.userId=account.first; app.store.userName=account.second
                app.api.forget()
                CookieManager.getInstance().flush()
                web?.stopLoading(); popups.forEach { it.stopLoading() }
                onDone()
            } catch(e:kotlinx.coroutines.CancellationException) {throw e}
            catch(e:Exception) {status="Не удалось подтвердить вход: ${e.message}"; failed=true;finishing=false}
        }
    }

    // the token appears in the cookie when the sign-in is over (the page is a one-page app: look about once a second)
    LaunchedEffect(Unit) {
        while (true) {
            delay(1000)
            if (finishing) continue
            for(url in listOf("https://soundcloud.com/","https://m.soundcloud.com/","https://secure.soundcloud.com/","https://api-v2.soundcloud.com/")) {
                LoginSession.cookie(CookieManager.getInstance().getCookie(url))?.let(::capture)
            }
            for(view in listOfNotNull(web)+popups.toList()) {
                val url=view.url ?: continue
                if(LoginSession.soundCloudPage(url)) view.evaluateJavascript(LoginSession.STORAGE_SCRIPT) { result ->
                    LoginSession.storage(url,result)?.let(::capture)
                }
            }
        }
    }

    Column(Modifier.fillMaxSize().background(C.bg).statusBarsPadding().navigationBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(44.dp).pressable(onBack), contentAlignment = Alignment.Center) { Icon(Ico.Back, 26.dp) }
            Text("Вход в SoundCloud", color = C.text, fontSize = 20.sp)
        }
        Text(status, color = C.muted, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp))
        Text("Если Google или другой сервис не разрешает вход во встроенном браузере, используйте QR с компьютера.", color = C.muted, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp))
        Row(Modifier.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Войти по QR с компьютера", color = C.accent, fontSize = 14.sp, modifier = Modifier.pressable(onQr).padding(8.dp))
            if (failed) Text("Повторить", color = C.accent, fontSize = 14.sp, modifier = Modifier.pressable { failed = false; tried.clear();status = "Войдите в SoundCloud как обычно"; web?.reload() }.padding(8.dp))
        }
        DisposableEffect(Unit) {
            onDispose {
                web?.destroy()
                popups.toList().forEach { it.destroy() };popups.clear()
                runCatching { if (androidx.webkit.WebViewFeature.isFeatureSupported(androidx.webkit.WebViewFeature.PROXY_OVERRIDE)) androidx.webkit.ProxyController.getInstance().clearProxyOverride({ it.run() }, {}) }
            }
        }
        Box(Modifier.weight(1f)) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { c ->
                WebView(c).also { w ->
                    w.settings.javaScriptEnabled = true
                    w.settings.domStorageEnabled = true
                    w.settings.setSupportMultipleWindows(true)
                    w.settings.javaScriptCanOpenWindowsAutomatically=true
                    w.settings.userAgentString = USER_AGENT
                    CookieManager.getInstance().setAcceptCookie(true)
                    CookieManager.getInstance().setAcceptThirdPartyCookies(w, true)
                    w.webViewClient = object : WebViewClient() {
                        override fun onPageFinished(v: WebView?, url: String?) { if (!failed && !finishing) status = "Войдите в SoundCloud как обычно" }
                        override fun shouldInterceptRequest(v: WebView, r: WebResourceRequest): WebResourceResponse? {
                            LoginSession.request(r.url.toString(),r.requestHeaders)?.let(::capture)
                            return null
                        }
                        override fun onReceivedError(v: WebView, r: android.webkit.WebResourceRequest, e: android.webkit.WebResourceError) {
                            // only the page itself (not a picture or a script): the site is cut off here, the QR code from the computer still works
                            if (r.isForMainFrame) { failed = true; status = "Сайт SoundCloud не открывается с этого телефона (провайдер его закрывает)." }
                        }
                    }
                    w.webChromeClient=object:WebChromeClient() {
                        override fun onCreateWindow(view:WebView,isDialog:Boolean,isUserGesture:Boolean,resultMsg:android.os.Message):Boolean {
                            if(popups.size>=2) return false
                            val popup=WebView(c)
                            popup.settings.javaScriptEnabled=true;popup.settings.domStorageEnabled=true
                            popup.settings.userAgentString=USER_AGENT
                            CookieManager.getInstance().setAcceptThirdPartyCookies(popup,true)
                            popup.webViewClient=w.webViewClient
                            popup.webChromeClient=object:WebChromeClient() {override fun onCloseWindow(window:WebView){popups.remove(window);window.destroy()}}
                            val transport=resultMsg.obj as? WebView.WebViewTransport ?: run {popup.destroy();return false}
                            popups.add(popup);transport.webView=popup;resultMsg.sendToTarget();return true
                        }
                    }
                    w.setBackgroundColor(0xFF161414.toInt())
                    web = w
                    // the page goes the way the rest of the app goes (the bypass of the blocking, or the picked server):
                    // without it soundcloud.com does not open where it is cut off
                    val viaProxy = runCatching {
                        if (!androidx.webkit.WebViewFeature.isFeatureSupported(androidx.webkit.WebViewFeature.PROXY_OVERRIDE)) false
                        else {
                            val rule = if (Tunnel.port != 0) "socks5://127.0.0.1:${Tunnel.port}" else "127.0.0.1:${Bypass.port()}"
                            androidx.webkit.ProxyController.getInstance().setProxyOverride(
                                androidx.webkit.ProxyConfig.Builder().addProxyRule(rule).build(), { it.run() }, { w.loadUrl("https://soundcloud.com/signin") },
                            )
                            true
                        }
                    }.getOrDefault(false)
                    if (!viaProxy) w.loadUrl("https://soundcloud.com/signin")
                }
            },
        )
        popups.lastOrNull()?.let { popup -> key(popup) {
            Column(Modifier.fillMaxSize().background(C.bg)) {
                Text("Закрыть окно входа",color=C.accent,modifier=Modifier.pressable {popups.remove(popup);popup.destroy()}.padding(12.dp))
                AndroidView(factory={popup},modifier=Modifier.weight(1f))
            }
        } }
        }
    }
}
