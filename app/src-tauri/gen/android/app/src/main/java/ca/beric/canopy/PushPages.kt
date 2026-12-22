package ca.beric.canopy

import android.content.Context
import android.content.SharedPreferences
import java.security.SecureRandom

/**
 * The backends that may push to this phone. Each one's page gets a random id, and the backend
 * sends that id with a push, so Google never sees a backend's address and a push whose id is
 * not here is dropped. It is kept in preferences, where PushService reads it with no Rust.
 */
internal object PushPages {
  private fun kept(context: Context): SharedPreferences =
    context.getSharedPreferences("canopy.push", Context.MODE_PRIVATE)

  /** The id of a backend's page, made on the first ask. */
  fun id(context: Context, origin: String): String {
    val pages = kept(context)
    pages.all.entries.firstOrNull { it.value == origin }?.let { return it.key }
    val bytes = ByteArray(16).also { SecureRandom().nextBytes(it) }
    val id = bytes.joinToString("") { "%02x".format(it) }
    pages.edit().putString(id, origin).commit()
    return id
  }

  fun origin(context: Context, id: String): String? = kept(context).getString(id, null)

  /** Forgets a backend. True when no other one is left. */
  fun drop(context: Context, origin: String): Boolean {
    val pages = kept(context)
    val edit = pages.edit()
    pages.all.forEach { (id, held) -> if (held == origin) edit.remove(id) }
    edit.commit()
    return pages.all.isEmpty()
  }
}
