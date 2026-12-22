package ca.beric.canopy

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.messaging.FirebaseMessaging

@InvokeArg
class PushArgs {
  lateinit var origin: String
}

/**
 * Turns push on and off for a backend. Only push.rs calls these commands. The app asks Google
 * for a token when the person turns push on, and never before: the manifest switches off
 * Firebase's own start.
 */
@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  /** Answers the phone's token and the id of this backend's page. */
  @Command
  fun on(invoke: Invoke) {
    val origin = invoke.parseArgs(PushArgs::class.java).origin
    FirebaseMessaging.getInstance().token.addOnCompleteListener { asked ->
      if (!asked.isSuccessful) {
        invoke.reject("Google gave this phone no push token: ${asked.exception?.message ?: "no reason given"}")
        return@addOnCompleteListener
      }
      val ret = JSObject()
      ret.put("token", asked.result)
      ret.put("page", PushPages.id(activity, origin))
      invoke.resolve(ret)
    }
  }

  /** Pushes for this backend stop here at once. With no backend left the token goes too. */
  @Command
  fun off(invoke: Invoke) {
    val origin = invoke.parseArgs(PushArgs::class.java).origin
    if (!PushPages.drop(activity, origin)) {
      invoke.resolve()
      return
    }
    FirebaseMessaging.getInstance().deleteToken().addOnCompleteListener { invoke.resolve() }
  }
}
