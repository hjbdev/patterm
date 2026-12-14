package dev.patterm.client

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Encrypted, origin-bound storage for Patterm's session cookie.
 *
 * The password is never stored. A separate encrypted record holds a short project preview. The cookie is
 * sealed with an AES-GCM key that lives in the Android Keystore and never leaves it, so the
 * ciphertext in SharedPreferences is useless without this app's Keystore entry (including in a
 * backup restored onto another install). Every origin has its own record, and the origin is
 * also the GCM additional data, so one server's cookie can never be read as another's.
 *
 * [init] sets the current origin before `System.loadLibrary("patterm_ui")`. The library then
 * passes the origin of the connection that made each request to [loadCookie], [saveCookie] and
 * [clearCookie]; a call for any origin other than the current one is ignored. That drops a late
 * reply from a server the chooser has left behind, and stops an in-flight save from restoring a
 * session after [clear].
 *
 * [saveCache] and [loadCache] keep display-only JSON in [ReadCache]. Both take the cookie the
 * caller holds and act only while it is exactly the saved cookie for the current origin, checked
 * under the same lock as every write, so a reply from an old or forgotten session can never put
 * rows back. Rows are sealed against the saved cookie's IV as well, and the whole cache is wiped
 * whenever the cookie changes or is forgotten.
 */
object SessionStore {
    private const val PREFS_NAME = "patterm.session"
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val KEY_ALIAS = "patterm.session.v1"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val TAG_BITS = 128
    private const val SESSION_COOKIE = "patterm_session"
    private const val MAX_COOKIE_LENGTH = 8192
    private const val SUFFIX_ORIGIN = ".origin"
    private const val SUFFIX_IV = ".iv"
    private const val SUFFIX_CIPHERTEXT = ".ciphertext"

    private val lock = Any()
    private var generation = 0L

    @Volatile
    private var appContext: Context? = null

    /** The origin from the latest [init]; no other server may read or write a record. */
    @Volatile
    private var currentOrigin: String? = null

    /** Remembers the application context and binds storage to the chosen server. */
    @JvmStatic
    fun init(context: Context, origin: String): Long {
        val app = context.applicationContext
        appContext = app
        val bound = serverOrigin(origin)
        synchronized(lock) {
            currentOrigin = bound
            if (bound == null) {
                clearAll(app)
            } else if (prefs(app).getString(bucketName(bound) + SUFFIX_IV, null) == null) {
                // No session to read with: drop anything a crash left between logout and wipe.
                ReadCache.wipe(app)
            }
            return ++generation
        }
    }

    /** The forget button: removes every saved session and refuses later saves until the next [init]. */
    @JvmStatic
    fun clear(context: Context) {
        val app = context.applicationContext
        appContext = app
        synchronized(lock) {
            generation++
            currentOrigin = null
            clearAll(app)
        }
    }

    /** The saved cookie for [origin], or null when there is none or it failed to open. */
    @JvmStatic
    fun loadCookie(origin: String): String? = read(origin, false)

    @JvmStatic
    fun loadPreview(origin: String): String? = read(origin, true)

    // Changing the session changes the IV and invalidates the preview, even across a crash.
    private fun aad(prefs: SharedPreferences, origin: String, preview: Boolean): ByteArray? {
        if (!preview) return origin.toByteArray(Charsets.UTF_8)
        val session = prefs.getString(bucketName(origin) + SUFFIX_IV, null) ?: return null
        return "projects.v1:$origin:$session".toByteArray(Charsets.UTF_8)
    }

    private fun read(origin: String, preview: Boolean): String? {
        val app = appContext ?: return null
        val bound = serverOrigin(origin) ?: return null
        val bucket = bucketName(bound) + if (preview) ".projects" else ""
        synchronized(lock) {
            if (bound != currentOrigin) {
                return null
            }
            val stored = prefs(app)
            if (stored.getString(bucket + SUFFIX_ORIGIN, null) != bound) {
                return null
            }
            val iv = stored.getString(bucket + SUFFIX_IV, null) ?: return null
            val sealed = stored.getString(bucket + SUFFIX_CIPHERTEXT, null) ?: return null
            return try {
                val cipher = Cipher.getInstance(TRANSFORMATION)
                cipher.init(
                    Cipher.DECRYPT_MODE,
                    secretKey(),
                    GCMParameterSpec(TAG_BITS, Base64.decode(iv, Base64.NO_WRAP)),
                )
                cipher.updateAAD(aad(stored, bound, preview) ?: return null)
                val plain = cipher.doFinal(Base64.decode(sealed, Base64.NO_WRAP))
                val cookie = String(plain, Charsets.UTF_8)
                if (preview) {
                    val time = cookie.substringBefore(':').toLongOrNull() ?: return null
                    if (System.currentTimeMillis() - time !in 0L..86_400_000L) {
                        remove(stored, bucket)
                        return null
                    }
                    return cookie.substringAfter(':')
                }
                if (isSessionCookie(cookie)) {
                    cookie
                } else {
                    remove(stored, bucket)
                    null
                }
            } catch (failed: Exception) {
                // A lost key or a damaged record can never be useful again.
                remove(stored, bucket)
                null
            }
        }
    }

    // A previous activity can finish a probe after the same server has been reopened.
    // Login is explicit. Rotation and expiry must also match the session that sent the request.
    @JvmStatic
    fun replaceCookie(origin: String, launch: Long, expected: String, next: String, login: Boolean): Boolean = synchronized(lock) {
        if (launch != generation || currentOrigin == null || serverOrigin(origin) != currentOrigin) return false
        if (!login && loadCookie(origin).orEmpty() != expected) return false
        if (next.isNotEmpty()) return saveCookie(origin, next)
        clearCookie(origin)
        true
    }

    /** Saves [cookie] for [origin]. False only means the next launch asks for the password. */
    @JvmStatic
    fun saveCookie(origin: String, cookie: String): Boolean = synchronized(lock) {
        val value = cookie.trim()
        if (!isSessionCookie(value)) return false
        // The same cookie again keeps its IV, so the preview and cache stay valid.
        if (loadCookie(origin) == value) return true
        // A new session: wipe first, so a crash before the write still leaves nothing readable.
        val app = appContext ?: return false
        if (serverOrigin(origin) != currentOrigin) return false
        ReadCache.wipe(app)
        write(origin, value, false)
    }

    /**
     * Saves display-only [json] under [key] while [cookie] is still the saved session for
     * [origin]. False means nothing was stored; the caller simply fetches again later.
     */
    @JvmStatic
    fun saveCache(origin: String, cookie: String, key: String, json: String): Boolean =
        withSession(origin, cookie) { app, bound, session ->
            ReadCache.save(app, secretKey(), bound, session, key, json)
        } ?: false

    // Only the current activity may read the saved session’s index during startup.
    @JvmStatic
    fun loadStartup(origin: String, cookie: String, launch: Long): String? = synchronized(lock) {
        if (generation != launch) return null
        loadCache(origin, cookie, "workspace-v2")
    }

    /** The JSON saved under [key] for [cookie]'s session on [origin], or null. */
    @JvmStatic
    fun loadCache(origin: String, cookie: String, key: String): String? =
        withSession(origin, cookie) { app, bound, session ->
            ReadCache.load(app, secretKey(), bound, session, key)
        }

    /** Runs [action] under the lock only while [cookie] is exactly the current origin's session. */
    private fun <T> withSession(
        origin: String,
        cookie: String,
        action: (Context, String, String) -> T?,
    ): T? = synchronized(lock) {
        val app = appContext ?: return null
        val bound = serverOrigin(origin) ?: return null
        if (bound != currentOrigin || cookie.isEmpty() || loadCookie(bound) != cookie) return null
        val session = prefs(app).getString(bucketName(bound) + SUFFIX_IV, null) ?: return null
        try {
            action(app, bound, session)
        } catch (failed: Exception) {
            null
        }
    }

    @JvmStatic
    fun savePreview(origin: String, cookie: String, json: String): Boolean = synchronized(lock) {
        // Check and write under the same lock so a late save cannot cross a login or Forget.
        json.length <= 32768 && loadCookie(origin) == cookie &&
            write(origin, "${System.currentTimeMillis()}:$json", true)
    }

    private fun write(origin: String, value: String, preview: Boolean): Boolean {
        val app = appContext ?: return false
        val bound = serverOrigin(origin) ?: return false
        val bucket = bucketName(bound) + if (preview) ".projects" else ""
        synchronized(lock) {
            // Checked under the lock so a save racing [clear] cannot put a session back.
            if (bound != currentOrigin) {
                return false
            }
            return try {
                val cipher = Cipher.getInstance(TRANSFORMATION)
                cipher.init(Cipher.ENCRYPT_MODE, secretKey())
                cipher.updateAAD(aad(prefs(app), bound, preview) ?: return false)
                val iv = cipher.iv
                val sealed = cipher.doFinal(value.toByteArray(Charsets.UTF_8))
                prefs(app).edit()
                    .putString(bucket + SUFFIX_ORIGIN, bound)
                    .putString(bucket + SUFFIX_IV, Base64.encodeToString(iv, Base64.NO_WRAP))
                    .putString(
                        bucket + SUFFIX_CIPHERTEXT,
                        Base64.encodeToString(sealed, Base64.NO_WRAP),
                    )
                    .commit()
            } catch (failed: Exception) {
                false
            }
        }
    }

    /** Forgets [origin]'s record, leaving other servers' sessions alone. */
    @JvmStatic
    fun clearCookie(origin: String) {
        val app = appContext ?: return
        val bound = serverOrigin(origin) ?: return
        val bucket = bucketName(bound)
        synchronized(lock) {
            if (bound != currentOrigin) {
                return
            }
            ReadCache.wipe(app)
            remove(prefs(app), "$bucket.projects")
            remove(prefs(app), bucket)
        }
    }

    /// Callers hold [lock].
    private fun clearAll(context: Context) {
        ReadCache.wipe(context)
        prefs(context).edit().clear().commit()
    }

    private fun prefs(context: Context): SharedPreferences =
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private fun remove(prefs: SharedPreferences, bucket: String) {
        prefs.edit()
            .remove(bucket + SUFFIX_ORIGIN)
            .remove(bucket + SUFFIX_IV)
            .remove(bucket + SUFFIX_CIPHERTEXT)
            .commit()
    }

    private fun secretKey(): SecretKey {
        val store = KeyStore.getInstance(ANDROID_KEYSTORE)
        store.load(null, null)
        (store.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let {
            return it.secretKey
        }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build(),
        )
        return generator.generateKey()
    }

    private fun isSessionCookie(cookie: String): Boolean {
        if (cookie.isEmpty() || cookie.length > MAX_COOKIE_LENGTH) {
            return false
        }
        if (cookie.indexOf('\r') >= 0 || cookie.indexOf('\n') >= 0) {
            return false
        }
        return cookie.substringBefore('=', "").trim() == SESSION_COOKIE
    }

    private fun bucketName(origin: String): String =
        Base64.encodeToString(origin.toByteArray(Charsets.UTF_8), Base64.NO_WRAP or Base64.URL_SAFE)

    // -1 reads the setting, -2 checks whether this network permits speculative reads.
    @JvmStatic
    fun prefetch(action: Int): Int {
        val app = appContext ?: return 2
        val prefs = app.getSharedPreferences("patterm.network", Context.MODE_PRIVATE)
        if (action in 0..2) prefs.edit().putInt("prefetch", action).apply()
        val mode = prefs.getInt("prefetch", 0)
        if (action != -2 || mode == 2) return mode
        val cm = app.getSystemService(android.net.ConnectivityManager::class.java) ?: return 2
        if (cm.restrictBackgroundStatus == android.net.ConnectivityManager.RESTRICT_BACKGROUND_STATUS_ENABLED) return 2
        return if (mode == 0 && cm.isActiveNetworkMetered) 2 else mode
    }
}
