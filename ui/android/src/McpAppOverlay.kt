package dev.patterm.client

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebMessage
import android.webkit.WebMessagePort
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.security.SecureRandom

/**
 * Inline hardened [WebView] overlay manager for MCP Apps inside [MainActivity].
 *
 * Mirrors `mcp_app_web.rs`:
 * - Keeps mounted WebViews inside a single clipped [FrameLayout] so entering
 *   and exiting fullscreen never reparents or reloads the WebView.
 * - Loads Patterm's own `/mcp-apps/{sha256}?embed=1` host page (which mounts
 *   the untrusted guest inside an opaque-origin `srcdoc` iframe under HTTP CSP
 *   `sandbox allow-scripts allow-forms`).
 * - Injects the Patterm session cookie strictly for the configured host origin,
 *   blocks top-level navigation off `/mcp-apps/`, and disables file/content/DOM
 *   storage access on the WebView.
 * - Delivers bounded `ui/resource-teardown` before destroying a removed WebView.
 */
internal class McpAppOverlay(
    private val activity: Activity,
    private val serverOrigin: String,
    private val onSizeChanged: (String, Float) -> Unit,
    private val onDisplayModeChanged: (String, Boolean) -> Unit,
    private val onMessage: (String, String, Int) -> Unit,
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val density = activity.resources.displayMetrics.density

    private val layer = FrameLayout(activity).apply {
        clipChildren = true
        clipToPadding = true
        visibility = View.GONE
        setBackgroundColor(Color.TRANSPARENT)
    }

    private val fsTitle = TextView(activity).apply {
        setTextColor(0xFFFAFAFA.toInt())
        textSize = 14f
        maxLines = 1
    }

    private val fsExitBtn = Button(activity).apply {
        text = "Exit fullscreen"
        isAllCaps = false
        setTextColor(0xFFFAFAFA.toInt())
        setBackgroundColor(0xFF18181B.toInt())
    }

    private val fsBarHeightPx = (44f * density).toInt()
    private val fsBar = LinearLayout(activity).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setBackgroundColor(0xFF111113.toInt())
        val pad = (12f * density).toInt()
        setPadding(pad, 0, pad, 0)
        visibility = View.GONE
        addView(fsTitle, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(
            fsExitBtn,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ),
        )
    }

    private class MountedSlot(
        val sha256: String,
        val allowedUrl: String,
        val webView: WebView,
        var bridgePort: WebMessagePort? = null,
        var isFullscreen: Boolean = false,
        var answersJson: String = "{}",
        var canAnswer: Boolean = false,
        var destroyed: Boolean = false,
        var finalizeDestroy: Runnable? = null,
    )

    private val secureRandom = SecureRandom()

    private val mounted = LinkedHashMap<String, MountedSlot>()
    private var tearingDownCount = 0
    private var layerShouldShow = false
    private var attached = false

    fun attachTo(root: FrameLayout) {
        if (attached) return
        attached = true
        root.addView(layer, FrameLayout.LayoutParams(0, 0))
        root.addView(
            fsBar,
            FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, fsBarHeightPx),
        )
    }

    fun sync(json: String) {
        mainHandler.post { applySync(json) }
    }

    fun resolveMessage(slotKey: String, token: Int, accepted: Boolean) {
        mainHandler.post {
            val slot = mounted[slotKey] ?: return@post
            if (!slot.destroyed) {
                slot.webView.evaluateJavascript(
                    "window.__pattermNativeResolveMessage && window.__pattermNativeResolveMessage($token, $accepted);",
                    null,
                )
            }
        }
    }

    fun clear() {
        mainHandler.post {
            val all = mounted.values.toList()
            mounted.clear()
            for (slot in all) destroySlot(slot)
            layerShouldShow = false
            fsBar.visibility = View.GONE
            refreshLayerVisibility()
        }
    }

    fun destroy() {
        clear()
        mainHandler.post {
            (layer.parent as? ViewGroup)?.removeView(layer)
            (fsBar.parent as? ViewGroup)?.removeView(fsBar)
        }
    }

    private fun refreshLayerVisibility() {
        layer.visibility = when {
            layerShouldShow -> View.VISIBLE
            tearingDownCount > 0 -> View.INVISIBLE
            else -> View.GONE
        }
    }

    private fun applySync(json: String) {
        val payload = runCatching { JSONObject(json) }.getOrNull() ?: return
        val visible = payload.optBoolean("visible", false)
        val slotsArr = payload.optJSONArray("slots")
        val slotCount = slotsArr?.length() ?: 0

        val activeKeys = HashSet<String>(slotCount)
        for (i in 0 until slotCount) {
            val s = slotsArr?.optJSONObject(i) ?: continue
            activeKeys.add(s.optString("key"))
        }
        val staleKeys = mounted.keys.filter { it !in activeKeys }
        for (key in staleKeys) {
            mounted.remove(key)?.let { destroySlot(it) }
        }

        if (!visible || slotCount == 0) {
            layerShouldShow = false
            fsBar.visibility = View.GONE
            refreshLayerVisibility()
            return
        }

        val vpArr = payload.optJSONArray("viewport")
        val vp = if (vpArr != null && vpArr.length() == 4) {
            floatArrayOf(
                vpArr.optDouble(0).toFloat(),
                vpArr.optDouble(1).toFloat(),
                vpArr.optDouble(2).toFloat(),
                vpArr.optDouble(3).toFloat(),
            )
        } else null

        var fsKey: String? = null
        var fsTitleText = "MCP App"
        for (i in 0 until slotCount) {
            val s = slotsArr?.optJSONObject(i) ?: continue
            if (s.optBoolean("fullscreen", false)) {
                fsKey = s.optString("key")
                fsTitleText = s.optString("title", "MCP App")
                break
            }
        }

        if (fsKey != null) {
            val activeFsKey = fsKey
            fsTitle.text = fsTitleText
            fsBar.visibility = View.VISIBLE
            fsExitBtn.setOnClickListener { onDisplayModeChanged(activeFsKey, false) }
            layerShouldShow = true
            layer.setBackgroundColor(0xFF09090B.toInt())
            val lp = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ).apply {
                topMargin = fsBarHeightPx
            }
            layer.layoutParams = lp
            refreshLayerVisibility()
        } else {
            fsBar.visibility = View.GONE
            layer.setBackgroundColor(Color.TRANSPARENT)
            if (vp != null && vp[2] > 1f && vp[3] > 1f) {
                layerShouldShow = true
                val lp = FrameLayout.LayoutParams(
                    (vp[2] * density).toInt().coerceAtLeast(1),
                    (vp[3] * density).toInt().coerceAtLeast(1),
                ).apply {
                    leftMargin = (vp[0] * density).toInt()
                    topMargin = (vp[1] * density).toInt()
                }
                layer.layoutParams = lp
            } else {
                layerShouldShow = false
            }
            refreshLayerVisibility()
        }

        for (i in 0 until slotCount) {
            val s = slotsArr?.optJSONObject(i) ?: continue
            val key = s.optString("key")
            val sha = s.optString("sha256")
            val url = s.optString("url")
            val fullscreen = s.optBoolean("fullscreen", false)
            val answersJson = s.optJSONObject("answers")?.toString() ?: "{}"
            val canAnswer = s.optBoolean("canAnswer", false)
            val rectArr = s.optJSONArray("rect") ?: continue
            if (rectArr.length() != 4) continue

            var entry = mounted[key]
            if (entry != null && entry.sha256 != sha) {
                mounted.remove(key)
                destroySlot(entry)
                entry = null
            }
            if (entry == null) {
                if (!isAllowedAppUrl(url)) continue
                entry = createSlot(key, sha, url, answersJson, canAnswer)
                mounted[key] = entry
                layer.addView(entry.webView)
            } else if (entry.answersJson != answersJson || entry.canAnswer != canAnswer) {
                entry.answersJson = answersJson
                entry.canAnswer = canAnswer
                entry.webView.evaluateJavascript(
                    "window.__pattermNativeSetFigureState && window.__pattermNativeSetFigureState(${entry.answersJson}, ${entry.canAnswer});",
                    null,
                )
            }

            if (fullscreen) {
                entry.webView.visibility = View.VISIBLE
                entry.webView.layoutParams = FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
                if (!entry.isFullscreen) {
                    entry.isFullscreen = true
                    entry.webView.evaluateJavascript(
                        "window.__pattermNativeSetDisplayMode && window.__pattermNativeSetDisplayMode('fullscreen');",
                        null,
                    )
                }
            } else if (fsKey != null) {
                entry.webView.visibility = View.GONE
            } else if (vp != null) {
                entry.webView.visibility = View.VISIBLE
                val rx = rectArr.optDouble(0).toFloat()
                val ry = rectArr.optDouble(1).toFloat()
                val rw = rectArr.optDouble(2).toFloat()
                val rh = rectArr.optDouble(3).toFloat()
                entry.webView.layoutParams = FrameLayout.LayoutParams(
                    (rw * density).toInt().coerceAtLeast(1),
                    (rh * density).toInt().coerceAtLeast(1),
                ).apply {
                    leftMargin = ((rx - vp[0]) * density).toInt()
                    topMargin = ((ry - vp[1]) * density).toInt()
                }
                if (entry.isFullscreen) {
                    entry.isFullscreen = false
                    entry.webView.evaluateJavascript(
                        "window.__pattermNativeSetDisplayMode && window.__pattermNativeSetDisplayMode('inline');",
                        null,
                    )
                }
            }
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun createSlot(
        slotKey: String,
        sha256: String,
        url: String,
        answersJson: String,
        canAnswer: Boolean,
    ): MountedSlot {
        // Scope the saved session cookie strictly to Patterm's own origin.
        val cookie = SessionStore.loadCookie(serverOrigin)
        if (!cookie.isNullOrBlank()) {
            val cm = CookieManager.getInstance()
            cm.setAcceptCookie(true)
            cm.setCookie(serverOrigin, cookie)
            cm.flush()
        }

        val wv = WebView(activity).apply {
            setBackgroundColor(0xFF111113.toInt())
            settings.javaScriptEnabled = true
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            settings.domStorageEnabled = false
            settings.databaseEnabled = false
            settings.setGeolocationEnabled(false)
            settings.setSupportMultipleWindows(false)
            settings.mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            if (Build.VERSION.SDK_INT >= 26) {
                settings.safeBrowsingEnabled = true
            }
            // Prevent third-party cookies inside the sandboxed guest.
            CookieManager.getInstance().setAcceptThirdPartyCookies(this, false)
        }

        val slot = MountedSlot(
            sha256 = sha256,
            allowedUrl = url,
            webView = wv,
            answersJson = answersJson,
            canAnswer = canAnswer,
        )

        // Never use `addJavascriptInterface` (which injects into all frames,
        // including the untrusted sandboxed `about:srcdoc` guest). Instead,
        // attach a main-frame, origin-restricted `WebMessagePort` once the
        // host `/mcp-apps/{sha256}?embed=1` page finishes loading.
        wv.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView,
                request: WebResourceRequest,
            ): Boolean {
                val target = request.url.toString()
                if (request.isForMainFrame) {
                    if (target == url) return false
                    openSafeExternal(target)
                    return true
                }
                return false
            }

            override fun onPageFinished(view: WebView, finishedUrl: String?) {
                if (slot.destroyed || finishedUrl == null || !isAllowedAppUrl(finishedUrl)) {
                    return
                }
                attachHostMessageChannel(slotKey, slot, view)
            }
        }

        wv.loadUrl(url)
        return slot
    }

    private fun attachHostMessageChannel(slotKey: String, slot: MountedSlot, view: WebView) {
        slot.bridgePort?.let { runCatching { it.close() } }
        slot.bridgePort = null

        val channel = view.createWebMessageChannel()
        val hostPort = channel[0]
        val pagePort = channel[1]
        slot.bridgePort = hostPort
        hostPort.setWebMessageCallback(
            object : WebMessagePort.WebMessageCallback() {
                override fun onMessage(port: WebMessagePort, message: WebMessage) {
                    val raw = message.data ?: return
                    handleBridgeMessage(slotKey, slot, raw)
                }
            },
            mainHandler,
        )

        val nonceBytes = ByteArray(16)
        secureRandom.nextBytes(nonceBytes)
        val nonce = buildString(32) {
            for (b in nonceBytes) {
                append(String.format("%02x", b))
            }
        }

        // `evaluateJavascript` executes strictly in the main frame, and
        // `postWebMessage(..., Uri.parse(serverOrigin))` transfers `pagePort`
        // strictly to the main frame only when its origin matches `serverOrigin`.
        view.evaluateJavascript(
            "window.__pattermExpectAndroidPort && window.__pattermExpectAndroidPort('$nonce');",
            null,
        )
        view.postWebMessage(
            WebMessage(nonce, arrayOf(pagePort)),
            Uri.parse(serverOrigin),
        )
        view.evaluateJavascript(
            "window.__pattermNativeSetFigureState && window.__pattermNativeSetFigureState(${slot.answersJson}, ${slot.canAnswer});",
            null,
        )
    }

    private fun handleBridgeMessage(slotKey: String, slot: MountedSlot, raw: String) {
        val payload = runCatching { JSONObject(raw) }.getOrNull() ?: return
        val kind = payload.optString("kind")
        if (kind == "teardown_complete") {
            slot.finalizeDestroy?.let {
                mainHandler.removeCallbacks(it)
                it.run()
            }
            return
        }
        if (slot.destroyed) return
        when (kind) {
            "size_changed" -> {
                val height = payload.optDouble("height", Double.NaN)
                if (height.isFinite()) {
                    onSizeChanged(slotKey, height.toFloat())
                }
            }
            "display_mode" -> {
                onDisplayModeChanged(slotKey, payload.optBoolean("fullscreen", false))
            }
            "message" -> {
                val text = payload.optString("text", "")
                val token = payload.optInt("token", -1)
                if (text.isNotBlank() && token >= 0) {
                    onMessage(slotKey, text, token)
                }
            }
            "open_link" -> {
                openSafeExternal(payload.optString("url", ""))
            }
        }
    }

    private fun isAllowedAppUrl(raw: String): Boolean {
        val target = runCatching { Uri.parse(raw) }.getOrNull() ?: return false
        val origin = runCatching { Uri.parse(serverOrigin) }.getOrNull() ?: return false
        if (!target.scheme.equals(origin.scheme, true)) return false
        if (!target.host.equals(origin.host, true)) return false
        if (target.port != origin.port) return false
        val path = target.path ?: return false
        return path.startsWith("/mcp-apps/") || path.startsWith("/figures/")
    }

    private fun openSafeExternal(raw: String) {
        val uri = runCatching { Uri.parse(raw) }.getOrNull() ?: return
        val scheme = uri.scheme?.lowercase() ?: return
        if (scheme != "http" && scheme != "https") return
        mainHandler.post {
            runCatching {
                activity.startActivity(Intent(Intent.ACTION_VIEW, uri))
            }
        }
    }

    private fun destroySlot(slot: MountedSlot) {
        if (slot.destroyed) return
        slot.destroyed = true
        slot.webView.visibility = View.INVISIBLE
        tearingDownCount += 1
        refreshLayerVisibility()
        val finish = Runnable {
            if (slot.finalizeDestroy == null) return@Runnable
            slot.finalizeDestroy = null
            slot.bridgePort?.let { runCatching { it.close() } }
            slot.bridgePort = null
            (slot.webView.parent as? ViewGroup)?.removeView(slot.webView)
            slot.webView.stopLoading()
            slot.webView.destroy()
            tearingDownCount = (tearingDownCount - 1).coerceAtLeast(0)
            refreshLayerVisibility()
        }
        slot.finalizeDestroy = finish
        slot.webView.evaluateJavascript(
            "window.__pattermNativeTeardown && window.__pattermNativeTeardown();",
            null,
        )
        mainHandler.postDelayed(finish, 300L)
    }
}
