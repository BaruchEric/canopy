package ca.beric.canopy

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.PendingIntent
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.webkit.WebView
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import app.tauri.PermissionState
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class NoteArgs {
  lateinit var title: String
  lateinit var body: String
  lateinit var key: String
  lateinit var link: String
}

@InvokeArg
class ClicksArgs {
  lateinit var handler: Channel
}

private const val CHANNEL = "waiting"
private const val ACTION = "ca.beric.canopy.NOTE"
private const val KEY = "ca.beric.canopy.key"
private const val LINK = "ca.beric.canopy.link"
private const val ASK = "notes"

// The numbers notes.rs reads: not asked yet, refused, allowed.
private const val NOT_DETERMINED = 0
private const val DENIED = 1
private const val GRANTED = 2

/**
 * The shell's notifications on Android. Only notes.rs calls these commands: a backend's page
 * is granted the bridge's own commands and none of a plugin's.
 */
@TauriPlugin(
  permissions = [Permission(strings = [Manifest.permission.POST_NOTIFICATIONS], alias = ASK)]
)
class NotesPlugin(private val activity: Activity) : Plugin(activity) {
  private val notes = NotificationManagerCompat.from(activity)
  private var clicks: Channel? = null
  private var waiting: JSObject? = null

  // Runs when the shell registers the plugin, with the intent that started the activity.
  // MainActivity has emptied one that was opened before.
  override fun load(webView: WebView) {
    super.load(webView)
    notes.createNotificationChannel(
      NotificationChannelCompat.Builder(CHANNEL, NotificationManagerCompat.IMPORTANCE_HIGH)
        .setName(activity.getString(R.string.notes_channel))
        .setDescription(activity.getString(R.string.notes_channel_about))
        .setShowBadge(true)
        .build()
    )
    tapped(activity.intent)
  }

  override fun onNewIntent(intent: Intent) = tapped(intent)

  /** Hands a tap on a notice to the shell, or keeps it until the shell listens. */
  private fun tapped(intent: Intent?) {
    if (intent?.action != ACTION) return
    val key = intent.getStringExtra(KEY) ?: return
    val link = intent.getStringExtra(LINK) ?: return
    val click = JSObject()
    click.put("key", key)
    click.put("link", link)
    val listener = clicks
    if (listener == null) waiting = click else listener.send(click)
  }

  @Command
  fun clicks(invoke: Invoke) {
    val listener = invoke.parseArgs(ClicksArgs::class.java).handler
    clicks = listener
    waiting?.let { listener.send(it) }
    waiting = null
    invoke.resolve()
  }

  @Command
  fun state(invoke: Invoke) = answer(invoke)

  /** Raises the system's prompt where Android has one and would still show it. */
  @Command
  fun ask(invoke: Invoke) {
    if (now() == NOT_DETERMINED) requestPermissionForAlias(ASK, invoke, "asked") else answer(invoke)
  }

  @PermissionCallback
  fun asked(invoke: Invoke) = answer(invoke)

  private fun answer(invoke: Invoke) {
    val ret = JSObject()
    ret.put("state", now())
    invoke.resolve(ret)
  }

  /**
   * The permission now. Before Android 13 there is no prompt, and an app may notify until the
   * person turns it off in the system's settings. From 13 on, Android shows its prompt again
   * after a first refusal and not after a second, and Tauri remembers which it was.
   */
  private fun now(): Int {
    if (notes.areNotificationsEnabled()) {
      val off = notes.getNotificationChannelCompat(CHANNEL)?.importance ==
        NotificationManagerCompat.IMPORTANCE_NONE
      return if (off) DENIED else GRANTED
    }
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return DENIED
    return when (getPermissionState(ASK)) {
      PermissionState.PROMPT, PermissionState.PROMPT_WITH_RATIONALE -> NOT_DETERMINED
      // Allowed as a permission and turned off in the settings, or refused for good.
      else -> DENIED
    }
  }

  /** Whether the person is looking at the app, whose page shows what waits by itself. */
  private fun inFront(): Boolean =
    (activity as? LifecycleOwner)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED) == true

  // The page asks only while it is hidden. A call that comes with the app in front was made
  // while Android had the app stopped, and it is dropped.
  //
  // The shell asks for the state first, and `now` covers the permission lint looks for.
  @SuppressLint("MissingPermission")
  @Command
  fun show(invoke: Invoke) {
    val note = invoke.parseArgs(NoteArgs::class.java)
    if (now() != GRANTED || inFront()) {
      invoke.resolve()
      return
    }
    // Android tells two pending intents apart by the intent's data and not by its extras, so
    // the key goes into the data too. Without it every notice would open the newest one's item.
    val open = Intent(activity, MainActivity::class.java)
      .setAction(ACTION)
      .setData(Uri.fromParts("canopy-note", note.key, null))
      .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
      .putExtra(KEY, note.key)
      .putExtra(LINK, note.link)
    val tap = PendingIntent.getActivity(
      activity, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
    )
    val shown = NotificationCompat.Builder(activity, CHANNEL)
      .setSmallIcon(R.drawable.ic_note)
      .setContentTitle(note.title)
      .setContentText(note.body)
      .setStyle(NotificationCompat.BigTextStyle().bigText(note.body))
      .setPriority(NotificationCompat.PRIORITY_HIGH)
      .setContentIntent(tap)
      .setAutoCancel(true)
      .build()
    // The key is the tag, so a newer notice with the same key replaces the older one.
    notes.notify(note.key, 1, shown)
    invoke.resolve()
  }
}
