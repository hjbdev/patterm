package dev.patterm.client

import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

// The camera app writes the photo here, in Patterm's cache. It is not exported: the camera can
// open the one file it was asked for and nothing else.
class CameraPhotoProvider : ContentProvider() {
    // Only this process holds attachments, so photos left by an earlier one belong to no draft.
    override fun onCreate(): Boolean {
        val folder = folder(context!!)
        folder.deleteRecursively()
        folder.mkdirs()
        return true
    }

    override fun getType(uri: Uri) = "image/jpeg"

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
        ParcelFileDescriptor.open(file(context!!, uri), ParcelFileDescriptor.parseMode(mode))

    override fun query(
        uri: Uri, projection: Array<out String>?, selection: String?,
        selectionArgs: Array<out String>?, sortOrder: String?
    ): Cursor {
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val file = file(context!!, uri)
        return MatrixCursor(columns, 1).apply {
            addRow(columns.map {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> file.name
                    OpenableColumns.SIZE -> file.length()
                    else -> null
                }
            })
        }
    }

    override fun insert(uri: Uri, values: ContentValues?) = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
    override fun update(
        uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?
    ) = 0

    companion object {
        private fun folder(context: Context) = File(context.cacheDir, "camera")

        private fun file(context: Context, uri: Uri) =
            File(folder(context), File(uri.path.orEmpty()).name)

        // Kept here, since Android can recreate the activity while the camera is in front.
        private var expected: Uri? = null

        /** Opens the camera app, which needs no permission as long as Patterm doesn't ask for one. */
        fun capture(context: Context): Intent {
            val name = SimpleDateFormat("'IMG_'yyyyMMdd_HHmmss'.jpg'", Locale.ROOT).format(Date())
            val uri = Uri.parse("content://${context.packageName}.camera/$name")
            expected = uri
            return Intent(MediaStore.ACTION_IMAGE_CAPTURE).apply {
                putExtra(MediaStore.EXTRA_OUTPUT, uri)
                clipData = ClipData.newRawUri("", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
        }

        /** The photo the camera was last asked for, once, if it wrote one. */
        fun take(context: Context): Uri? {
            val photo = expected?.takeIf { file(context, it).length() > 0 }
            expected = null
            return photo
        }
    }
}
