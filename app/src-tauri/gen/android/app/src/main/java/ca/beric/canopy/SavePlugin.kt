package ca.beric.canopy

import android.app.Activity
import android.content.ContentValues
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.util.Base64
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.annotation.RequiresApi
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.OutputStream
import java.util.UUID
import java.util.concurrent.Executors

@InvokeArg
class SaveArgs {
  /** The file this part belongs to, as the first part's answer named it. None on the first. */
  var id: String? = null
  lateinit var name: String
  /** The part's bytes in base64. */
  lateinit var part: String
  var last: Boolean = false
}

/**
 * Writes a file a page saves into the phone's Downloads. Android's web view does nothing with a
 * link that has a download, so the page hands the bytes over in parts (save.rs). Only save.rs
 * calls this. The file shows in Downloads once its last part is written, and the phone says so,
 * since the page cannot tell what became of a download in any browser.
 */
@TauriPlugin
class SavePlugin(private val activity: Activity) : Plugin(activity) {
  private class Open(val uri: Uri, val out: OutputStream)

  /** The files being written, oldest first. Only the thread below touches it. */
  private val open = LinkedHashMap<String, Open>()
  private val disk = Executors.newSingleThreadExecutor()

  @Command
  fun part(invoke: Invoke) {
    val args = invoke.parseArgs(SaveArgs::class.java)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
      say("canopy can save files from Android 10 on")
      invoke.reject("this Android is too old")
      return
    }
    disk.execute {
      val id = args.id ?: UUID.randomUUID().toString()
      try {
        val file = if (args.id == null) begin(id, args.name) else open[id]
        checkNotNull(file) { "no such file is being saved" }
        file.out.write(Base64.decode(args.part, Base64.DEFAULT))
        if (args.last) {
          open.remove(id)
          say("Saved to Downloads: ${finish(file) ?: args.name}")
        }
        val ret = JSObject()
        ret.put("id", id)
        invoke.resolve(ret)
      } catch (err: Exception) {
        open.remove(id)?.let(::drop)
        say("canopy could not save ${args.name}")
        invoke.reject(err.message ?: "the file could not be written")
      }
    }
  }

  @RequiresApi(Build.VERSION_CODES.Q)
  private fun begin(id: String, name: String): Open {
    // A page that went away in the middle of a file never sends its last part.
    while (open.size >= MOST_OPEN) {
      val oldest = open.keys.first()
      open.remove(oldest)?.let(::drop)
    }
    // Android adds an ending of its own to a name that does not fit the type, so the type
    // comes from the name. One Android does not know keeps the name as it is.
    val ending = name.substringAfterLast('.', "").lowercase()
    val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ending) ?: "application/octet-stream"
    val values = ContentValues()
    values.put(MediaStore.MediaColumns.DISPLAY_NAME, name)
    values.put(MediaStore.MediaColumns.MIME_TYPE, type)
    values.put(MediaStore.MediaColumns.IS_PENDING, 1)
    val store = activity.contentResolver
    val uri = checkNotNull(store.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)) { "Downloads took no file" }
    val out = try {
      checkNotNull(store.openOutputStream(uri)) { "Downloads took no bytes" }
    } catch (err: Exception) {
      store.delete(uri, null, null)
      throw err
    }
    return Open(uri, out).also { open[id] = it }
  }

  /** Lets the file show, and answers the name it got: Android numbers a second one. */
  @RequiresApi(Build.VERSION_CODES.Q)
  private fun finish(file: Open): String? {
    val store = activity.contentResolver
    try {
      file.out.close()
      val values = ContentValues()
      values.put(MediaStore.MediaColumns.IS_PENDING, 0)
      store.update(file.uri, values, null, null)
    } catch (err: Exception) {
      drop(file)
      throw err
    }
    return store.query(file.uri, arrayOf(MediaStore.MediaColumns.DISPLAY_NAME), null, null, null)?.use {
      if (it.moveToFirst()) it.getString(0) else null
    }
  }

  private fun drop(file: Open) {
    runCatching { file.out.close() }
    runCatching { activity.contentResolver.delete(file.uri, null, null) }
  }

  private fun say(words: String) {
    activity.runOnUiThread { Toast.makeText(activity, words, Toast.LENGTH_LONG).show() }
  }

  private companion object {
    const val MOST_OPEN = 4
  }
}
