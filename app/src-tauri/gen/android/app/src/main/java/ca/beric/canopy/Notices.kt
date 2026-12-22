package ca.beric.canopy

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/**
 * The notices canopy shows, for NotesPlugin, which a page asks, and for PushService, which
 * runs with no activity, no page and no Rust. So nothing here may need more than a Context.
 */
internal object Notices {
  const val CHANNEL = "waiting"
  const val ACTION = "ca.beric.canopy.NOTE"
  const val KEY = "ca.beric.canopy.key"
  const val LINK = "ca.beric.canopy.link"

  fun channel(context: Context) {
    NotificationManagerCompat.from(context).createNotificationChannel(
      NotificationChannelCompat.Builder(CHANNEL, NotificationManagerCompat.IMPORTANCE_HIGH)
        .setName(context.getString(R.string.notes_channel))
        .setDescription(context.getString(R.string.notes_channel_about))
        .setShowBadge(true)
        .build()
    )
  }

  /** Whether Android would show a notice now: the app is allowed to, and its channel is on. */
  fun allowed(context: Context): Boolean {
    val notes = NotificationManagerCompat.from(context)
    return notes.areNotificationsEnabled() && !channelOff(notes)
  }

  fun channelOff(notes: NotificationManagerCompat): Boolean =
    notes.getNotificationChannelCompat(CHANNEL)?.importance ==
      NotificationManagerCompat.IMPORTANCE_NONE

  /**
   * Shows a notice. The key is its tag, so a newer one with the same key takes the older
   * one's place, and with `once` it does so without a sound. Call it when `allowed` says yes.
   */
  @SuppressLint("MissingPermission")
  fun show(context: Context, title: String, body: String, key: String, link: String, once: Boolean) {
    // Android tells two pending intents apart by the intent's data and not by its extras, so
    // the key goes into the data too. Without it every notice would open the newest one's item.
    val open = Intent(context, MainActivity::class.java)
      .setAction(ACTION)
      .setData(Uri.fromParts("canopy-note", key, null))
      .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
      .putExtra(KEY, key)
      .putExtra(LINK, link)
    val tap = PendingIntent.getActivity(
      context, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    val shown = NotificationCompat.Builder(context, CHANNEL)
      .setSmallIcon(R.drawable.ic_note)
      .setContentTitle(title)
      .setContentText(body)
      .setStyle(NotificationCompat.BigTextStyle().bigText(body))
      .setPriority(NotificationCompat.PRIORITY_HIGH)
      .setContentIntent(tap)
      .setAutoCancel(true)
      .setOnlyAlertOnce(once)
      .build()
    NotificationManagerCompat.from(context).notify(key, 1, shown)
  }
}
