package ca.beric.canopy

import android.net.Uri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

// The lengths bridge.rs cuts a page's own notices to.
private const val TITLE_MAX = 120
private const val BODY_MAX = 400
private const val KEY_MAX = 300

// The key of the test push (canopy-core's test_note).
private const val TEST = "test"

/**
 * Shows a push as a notice. Android starts the app's process for it when canopy is not
 * running, so there may be no activity and no page. The tap goes the way of any notice's:
 * link.rs reads the link against the backends the app lists.
 *
 * A new token needs nothing here. The page sends the phone's token on every load, and a
 * backend drops one that Google calls unregistered.
 */
class PushService : FirebaseMessagingService() {
  override fun onMessageReceived(message: RemoteMessage) {
    val data = message.data
    val origin = PushPages.origin(this, data["page"] ?: return) ?: return
    val title = data["title"] ?: return
    val key = data["key"] ?: return
    // The page shows what waits by itself while the person looks at it. A test push is asked
    // for from the page, so it shows at once.
    val looking = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
    if ((looking && key != TEST) || !Notices.allowed(this)) return
    val path = data["url"]?.takeIf { it.startsWith("/") } ?: "/"
    Notices.channel(this)
    Notices.show(
      this,
      title.take(TITLE_MAX),
      (data["body"] ?: "").take(BODY_MAX),
      key.take(KEY_MAX),
      "canopy://open?backend=${Uri.encode(origin)}&path=${Uri.encode(path)}",
      once = true
    )
  }
}
