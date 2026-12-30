package dev.patterm.client

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.ext.SdkExtensions
import android.provider.MediaStore
import android.text.InputType
import android.view.Gravity
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.WindowInsets
import android.view.WindowInsetsAnimation
import android.view.View
import android.window.BackEvent
import android.window.OnBackAnimationCallback
import android.window.OnBackInvokedDispatcher
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.EditorInfo
import android.widget.*
import dev.rune.RuneActivity
import java.net.URI

// Only an origin is accepted. Patterm constructs its own API and socket paths.
internal fun serverOrigin(input: String): String? {
    val value = input.trim()
    val uri = runCatching { URI(if ("://" in value) value else "https://$value") }.getOrNull()
        ?: return null
    if (!uri.scheme.equals("https", true) || uri.rawUserInfo != null ||
        uri.rawQuery != null || uri.rawFragment != null || uri.rawPath !in listOf("", "/")
    ) return null
    val host = uri.host?.lowercase() ?: return null
    val port = when (uri.port) {
        -1, 443 -> ""
        in 1..65535 -> ":${uri.port}"
        else -> return null
    }
    return "https://$host$port"
}

class ConnectActivity : Activity() {
    private external fun prewarmRenderer()
    private var launching = false

    override fun onResume() {
        super.onResume()
        launching = false
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Rune normally begins this work when the surface is about to be attached.
        // Overlap it with the chooser. No origin, cookies or networking are involved.
        Thread({
            System.loadLibrary("patterm_ui")
            prewarmRenderer()
        }, "patterm-render-init").start()
        val prefs = getSharedPreferences("connection", MODE_PRIVATE)
        val saved = prefs.getString("origin", "").orEmpty()
        fun dp(n: Int) = (resources.displayMetrics.density * n).toInt()
        val panel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_VERTICAL
            isFocusableInTouchMode = true
            setPadding(dp(28), dp(64), dp(28), dp(48))
        }
        fun label(value: String, size: Float, color: Int) = TextView(this).apply {
            text = value
            textSize = size
            setTextColor(color)
            setPadding(0, dp(8), 0, dp(12))
            panel.addView(this)
        }
        panel.addView(ImageView(this).apply { setImageResource(applicationInfo.icon) }, dp(56), dp(56))
        label("Connect to Patterm", 26f, Color.WHITE)
        label("Enter your server’s HTTPS address. If you use Tailscale, connect to your tailnet first.", 16f, 0xffbbbcc5.toInt())
        val address = EditText(this).apply {
            hint = "https://server.example.ts.net"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setSingleLine()
            imeOptions = EditorInfo.IME_ACTION_GO
            setText(saved)
            contentDescription = "Server address"
        }
        panel.addView(address)
        fun connect() {
            // Some keyboards deliver both Enter down and up as IME_ACTION_GO.
            if (launching) return
            val origin = serverOrigin(address.text.toString())
            if (origin == null) {
                address.error = "Use an HTTPS hostname, optionally with a port. Remove paths and credentials."
                return
            }
            if (origin != prefs.getString("origin", null)) {
                SessionStore.clear(this)
            }
            prefs.edit().putString("origin", origin).remove("offline").apply()
            address.setText(origin)
            panel.requestFocus()
            getSystemService(InputMethodManager::class.java)?.hideSoftInputFromWindow(address.windowToken, 0)
            launching = true
            startActivity(Intent(this, MainActivity::class.java).putExtra("origin", origin))
        }
        address.id = android.R.id.edit
        address.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_GO).also { if (it) connect() }
        }
        panel.addView(Button(this).apply {
            text = "Connect"
            isAllCaps = false
            setOnClickListener { connect() }
        })
        panel.addView(Button(this, null, android.R.attr.borderlessButtonStyle).apply {
            text = "Forget server and session"
            isAllCaps = false
            setOnClickListener {
                AlertDialog.Builder(this@ConnectActivity)
                    .setMessage("Remove the saved address, sign-in and cached conversations from this phone?")
                    .setNegativeButton("Cancel", null)
                    .setPositiveButton("Forget") { _, _ ->
                        SessionStore.clear(this@ConnectActivity)
                        prefs.edit().clear().apply()
                        address.text.clear()
                    }.show()
            }
        })
        setContentView(ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(0xff17171a.toInt())
            if (Build.VERSION.SDK_INT >= 30) {
                @Suppress("DEPRECATION")
                window.setDecorFitsSystemWindows(false)
                setOnApplyWindowInsetsListener { view, insets ->
                    val bars = WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                    val edges = insets.getInsets(bars or WindowInsets.Type.ime())
                    view.setPadding(edges.left, edges.top, edges.right, edges.bottom)
                    insets
                }
            }
            addView(panel)
        })
    }
}

// This activity is private. Never take a server URL from an external intent.
class MainActivity : RuneActivity() {
    private external fun configure(origin: String, launch: Long)
    private external fun attachMcpAppOverlay(overlay: Any?)
    private external fun onMcpAppSizeChanged(slotKey: String, height: Float)
    private external fun onMcpAppDisplayMode(slotKey: String, fullscreen: Boolean)
    private external fun onMcpAppMessage(slotKey: String, text: String, token: Int)
    private var mcpAppOverlay: McpAppOverlay? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        val origin = requireNotNull(serverOrigin(intent.getStringExtra("origin").orEmpty()))
        val launch = SessionStore.init(this, origin)
        System.loadLibrary("patterm_ui")
        configure(origin, launch)
        updateMotionPreference()
        // A phone can have a camera and no app that takes a photo for others.
        setHasCamera(packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) &&
            Intent(MediaStore.ACTION_IMAGE_CAPTURE).resolveActivity(packageManager) != null)
        super.onCreate(savedInstanceState)
        val overlay = McpAppOverlay(
            activity = this,
            serverOrigin = origin,
            onSizeChanged = { key, height -> onMcpAppSizeChanged(key, height) },
            onDisplayModeChanged = { key, fs -> onMcpAppDisplayMode(key, fs) },
            onMessage = { key, text, token -> onMcpAppMessage(key, text, token) },
        )
        (findViewById<View>(android.R.id.content) as? FrameLayout)?.let { root ->
            overlay.attachTo(root)
            mcpAppOverlay = overlay
            attachMcpAppOverlay(overlay)
        }
        forwardFlickEndpoint()
        if (Build.VERSION.SDK_INT >= 30) followKeyboard()
        if (Build.VERSION.SDK_INT >= 34) installBackPreview()
    }

    // Rune estimates pan velocity from MOVE samples. Android can put the last
    // part of a fast flick in UP alone. Forward that real sample before release,
    // leaving taps, stationary lifts and multi-finger gestures alone.
    private fun forwardFlickEndpoint() {
        val slop = ViewConfiguration.get(this).scaledTouchSlop
        val minSpeed = 250f * resources.displayMetrics.density
        var tracking = false
        var lastY = 0f
        var lastTime = 0L
        runeView.setOnTouchListener { _, event ->
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    tracking = event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
                    lastY = event.y
                    lastTime = event.eventTime
                }
                MotionEvent.ACTION_MOVE -> {
                    lastY = event.y
                    lastTime = event.eventTime
                }
                MotionEvent.ACTION_UP -> {
                    val dt = event.eventTime - lastTime
                    val dy = kotlin.math.abs(event.y - lastY)
                    if (tracking && event.flags and MotionEvent.FLAG_CANCELED == 0 &&
                        dt in 1L..99L && dy > slop && dy * 1000f >= minSpeed * dt
                    ) {
                        val move = MotionEvent.obtainNoHistory(event)
                        try {
                            move.action = MotionEvent.ACTION_MOVE
                            runeView.onTouchEvent(move)
                        } finally {
                            move.recycle()
                        }
                    }
                    tracking = false
                }
                MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_POINTER_DOWN -> tracking = false
            }
            false
        }
    }

    // RuneView consumes insets immediately. Hold the final layout at its parent until
    // Android supplies the interpolated insets, including on an interrupted IME slide.
    @android.annotation.TargetApi(30)
    private fun followKeyboard() {
        val parent = runeView.parent as View
        val ime = WindowInsets.Type.ime()
        val running = mutableSetOf<WindowInsetsAnimation>()
        parent.setOnApplyWindowInsetsListener { _, insets ->
            if (running.isEmpty()) insets else WindowInsets.CONSUMED
        }
        parent.setWindowInsetsAnimationCallback(object :
            WindowInsetsAnimation.Callback(WindowInsetsAnimation.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
            override fun onPrepare(animation: WindowInsetsAnimation) {
                if (animation.typeMask and ime != 0) running.add(animation)
            }

            override fun onProgress(
                insets: WindowInsets, runningAnimations: MutableList<WindowInsetsAnimation>
            ): WindowInsets {
                if (running.isNotEmpty()) runeView.dispatchApplyWindowInsets(insets)
                return insets
            }

            override fun onEnd(animation: WindowInsetsAnimation) {
                if (running.remove(animation) && running.isEmpty()) parent.requestApplyInsets()
            }
        })
    }

    private external fun setHasCamera(present: Boolean)

    // Rune asks for every attachment through the document picker. The + menu's Camera and Photos
    // name themselves by type (`attach.rs`), and open the system's own screens instead.
    override fun launchDocumentPicker(requestId: Long, intent: Intent) {
        CameraPhotoProvider.take(this)
        val types = intent.getStringArrayExtra(Intent.EXTRA_MIME_TYPES).orEmpty()
        super.launchDocumentPicker(requestId, when {
            intent.type == "image/vnd.patterm.camera" -> CameraPhotoProvider.capture(this)
            types.contentEquals(arrayOf("image/*", "video/*")) -> photoPicker() ?: intent
            else -> intent
        })
    }

    // Older phones without the photo picker browse their documents, limited to photos and videos.
    private fun photoPicker(): Intent? {
        val sdk = Build.VERSION.SDK_INT
        if (sdk < 33 && (sdk < 30 || SdkExtensions.getExtensionVersion(Build.VERSION_CODES.R) < 2)) {
            return null
        }
        return Intent(MediaStore.ACTION_PICK_IMAGES)
            .putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, MediaStore.getPickImagesMaxLimit())
    }

    @Suppress("DEPRECATION")
    @Deprecated("Deprecated in Android 11; RuneActivity avoids AndroidX.")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        // The camera answers with no address: the photo is where it was told to put it.
        val photo = CameraPhotoProvider.take(this)
        super.onActivityResult(requestCode, resultCode, photo?.let { Intent().setData(it) } ?: data)
    }

    private external fun setReducedMotion(reduce: Boolean)
    private external fun setBackProgress(value: Float)

    private fun updateMotionPreference() {
        setReducedMotion(!android.animation.ValueAnimator.areAnimatorsEnabled())
    }

    override fun onResume() {
        updateMotionPreference()
        super.onResume()
    }
    private var detachPreview: (() -> Unit)? = null

    @android.annotation.TargetApi(34)
    private fun installBackPreview() {
        val dispatcher = onBackInvokedDispatcher
        val callback = object : OnBackAnimationCallback {
            private fun render(value: Float) {
                setBackProgress(value)
                runeView.scheduleFrame()
            }

            override fun onBackProgressed(event: BackEvent) {
                if (android.animation.ValueAnimator.areAnimatorsEnabled()) render(event.progress)
            }

            override fun onBackCancelled() = render(0f)

            override fun onBackInvoked() {
                render(0f)
                if (!runeView.handleBack()) onUnhandledBack()
            }
        }
        // At equal priority the most recent registration wins. The IME still takes
        // precedence when shown, and Rune owns the actual Escape dispatch on commit.
        dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback)
        detachPreview = {
            dispatcher.unregisterOnBackInvokedCallback(callback)
            setBackProgress(0f)
        }
    }

    override fun onDestroy() {
        attachMcpAppOverlay(null)
        mcpAppOverlay?.destroy()
        mcpAppOverlay = null
        detachPreview?.invoke()
        super.onDestroy()
    }
}
