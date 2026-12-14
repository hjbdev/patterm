package dev.patterm.client

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import java.io.File
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * A small encrypted SQLite cache of display-only JSON, bound to one server session.
 *
 * Each row is sealed on its own with AES-GCM under the Keystore key [SessionStore] uses. The
 * additional data names the schema, the origin, the IV of the saved session cookie and the
 * caller's key, so a row can only ever open for the session that wrote it. Row ids are SHA-256
 * hashes of the same tuple, so the database never holds a readable key.
 *
 * Every function here expects the caller to hold [SessionStore]'s lock and to have checked the
 * origin and cookie; this object only stores, seals and evicts. Rows expire after 24 hours and
 * the cache keeps at most [MAX_RECORDS] rows and [MAX_TOTAL_BYTES] of ciphertext, evicting the
 * least recently used. The file lives in `noBackupFilesDir`, so backups never carry it.
 */
internal object ReadCache {
    private const val FILE_NAME = "patterm.readcache.db"
    private const val SCHEMA = "cache.v1"
    private const val SCHEMA_VERSION = 1
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val TAG_BITS = 128
    private const val MAX_AGE_MS = 86_400_000L
    private const val MAX_RECORDS = 21
    private const val MAX_TOTAL_BYTES = 50L * 1024 * 1024
    const val MAX_JSON_BYTES = 512 * 1024
    const val MAX_KEY_LENGTH = 1024

    private var database: SQLiteDatabase? = null

    /** Seals [json] under [key] for the session whose cookie IV is [session]. */
    fun save(
        context: Context,
        secret: SecretKey,
        origin: String,
        session: String,
        key: String,
        json: String,
    ): Boolean {
        val plain = json.toByteArray(Charsets.UTF_8)
        if (plain.size > MAX_JSON_BYTES || !validKey(key)) return false
        return try {
            val db = open(context)
            val now = System.currentTimeMillis()
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, secret)
            cipher.updateAAD(aad(origin, session, key))
            val sealed = cipher.doFinal("$now:".toByteArray(Charsets.UTF_8) + plain)
            val row = ContentValues().apply {
                put("id", id(origin, session, key))
                put("iv", cipher.iv)
                put("sealed", sealed)
                put("created", now)
                put("accessed", nextAccess(db))
                put("size", sealed.size.toLong())
            }
            db.beginTransaction()
            try {
                val written =
                    db.insertWithOnConflict("entries", null, row, SQLiteDatabase.CONFLICT_REPLACE) != -1L
                evict(db, now)
                db.setTransactionSuccessful()
                written
            } finally {
                db.endTransaction()
            }
        } catch (failed: Exception) {
            false
        }
    }

    /** The JSON saved under [key] for this session, or null when absent, stale or unreadable. */
    fun load(context: Context, secret: SecretKey, origin: String, session: String, key: String): String? {
        if (!validKey(key)) return null
        val db = try {
            open(context)
        } catch (failed: Exception) {
            return null
        }
        val rowId = id(origin, session, key)
        return try {
            val now = System.currentTimeMillis()
            val found = db.query(
                "entries",
                arrayOf("iv", "sealed", "created"),
                "id = ?",
                arrayOf(rowId),
                null,
                null,
                null,
            ).use { cursor ->
                if (!cursor.moveToFirst()) return null
                Triple(cursor.getBlob(0), cursor.getBlob(1), cursor.getLong(2))
            }
            val (iv, sealed, created) = found
            if (now - created !in 0L..MAX_AGE_MS) {
                delete(db, rowId)
                return null
            }
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, secret, GCMParameterSpec(TAG_BITS, iv))
            cipher.updateAAD(aad(origin, session, key))
            val text = String(cipher.doFinal(sealed), Charsets.UTF_8)
            // The sealed time must match the row, so editing the column cannot extend a record.
            if (text.substringBefore(':').toLongOrNull() != created) {
                delete(db, rowId)
                return null
            }
            val touched = ContentValues().apply { put("accessed", nextAccess(db)) }
            db.update("entries", touched, "id = ?", arrayOf(rowId))
            text.substringAfter(':')
        } catch (failed: Exception) {
            // A lost key, another session's row or a damaged record can never be useful again.
            try {
                delete(db, rowId)
            } catch (ignored: Exception) {
            }
            null
        }
    }

    /** Deletes the whole cache file, including rows a crash left behind. */
    fun wipe(context: Context) {
        try {
            database?.close()
        } catch (ignored: Exception) {
        }
        database = null
        try {
            SQLiteDatabase.deleteDatabase(file(context))
        } catch (ignored: Exception) {
        }
    }

    private fun open(context: Context): SQLiteDatabase {
        database?.takeIf { it.isOpen }?.let { return it }
        val db = SQLiteDatabase.openOrCreateDatabase(file(context), null)
        try {
            db.rawQuery("PRAGMA secure_delete = ON", null).use { it.moveToFirst() }
            if (db.version != SCHEMA_VERSION) {
                // Any other schema is a cache we cannot trust the shape of; start again.
                db.execSQL("DROP TABLE IF EXISTS entries")
                db.execSQL(
                    "CREATE TABLE entries (" +
                        "id TEXT PRIMARY KEY NOT NULL, " +
                        "iv BLOB NOT NULL, " +
                        "sealed BLOB NOT NULL, " +
                        "created INTEGER NOT NULL, " +
                        "accessed INTEGER NOT NULL, " +
                        "size INTEGER NOT NULL)",
                )
                db.version = SCHEMA_VERSION
            }
        } catch (failed: Exception) {
            db.close()
            throw failed
        }
        database = db
        return db
    }

    private fun file(context: Context): File = File(context.noBackupFilesDir, FILE_NAME)

    /** A strictly increasing counter, so recency never depends on the wall clock. */
    private fun nextAccess(db: SQLiteDatabase): Long =
        db.rawQuery("SELECT COALESCE(MAX(accessed), 0) + 1 FROM entries", null).use { cursor ->
            if (cursor.moveToFirst()) cursor.getLong(0) else 1L
        }

    private fun evict(db: SQLiteDatabase, now: Long) {
        db.delete(
            "entries",
            "created < ? OR created > ?",
            arrayOf((now - MAX_AGE_MS).toString(), now.toString()),
        )
        val doomed = ArrayList<String>()
        var count = 0
        var total = 0L
        db.query("entries", arrayOf("id", "size"), null, null, null, null, "accessed DESC").use { cursor ->
            while (cursor.moveToNext()) {
                val size = cursor.getLong(1)
                if (count < MAX_RECORDS && total + size <= MAX_TOTAL_BYTES) {
                    count += 1
                    total += size
                } else {
                    doomed.add(cursor.getString(0))
                }
            }
        }
        for (rowId in doomed) delete(db, rowId)
    }

    private fun delete(db: SQLiteDatabase, rowId: String) {
        db.delete("entries", "id = ?", arrayOf(rowId))
    }

    private fun validKey(key: String): Boolean =
        key.isNotEmpty() && key.length <= MAX_KEY_LENGTH && key.indexOf('\u0000') < 0

    // NUL separators keep the fields unambiguous; origins, base64 IVs and keys never need one.
    private fun tuple(origin: String, session: String, key: String): ByteArray =
        "$SCHEMA\u0000$origin\u0000$session\u0000$key".toByteArray(Charsets.UTF_8)

    private fun aad(origin: String, session: String, key: String): ByteArray = tuple(origin, session, key)

    private fun id(origin: String, session: String, key: String): String =
        MessageDigest.getInstance("SHA-256")
            .digest(tuple(origin, session, key))
            .joinToString("") { "%02x".format(it) }
}
