package ca.beric.canopy

import android.annotation.SuppressLint
import android.app.Activity
import android.os.Handler
import android.os.Looper
import android.webkit.WebChromeClient
import android.webkit.WebView
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class ClearArgs {
  lateinit var address: String
  lateinit var page: String
}

/** Loads the page of forget.rs, which clears the storage of the address it is loaded under. */
@TauriPlugin
class ForgetPlugin(private val activity: Activity) : Plugin(activity) {
  @SuppressLint("SetJavaScriptEnabled")
  @Command
  fun clear(invoke: Invoke) {
    val args = invoke.parseArgs(ClearArgs::class.java)
    activity.runOnUiThread {
      val view = WebView(activity)
      val main = Handler(Looper.getMainLooper())
      var answered = false
      fun answer(said: String) {
        if (answered) return
        answered = true
        main.removeCallbacksAndMessages(null)
        // Not from inside the view's own callback.
        main.post { view.destroy() }
        val ret = JSObject()
        ret.put("said", said)
        invoke.resolve(ret)
      }
      view.settings.javaScriptEnabled = true
      view.settings.domStorageEnabled = true
      view.settings.blockNetworkLoads = true
      view.webChromeClient = object : WebChromeClient() {
        override fun onReceivedTitle(from: WebView?, title: String?) {
          if (title == "cleared" || title?.startsWith("failed") == true) answer(title)
        }
      }
      main.postDelayed({ answer("no answer in time") }, 10_000)
      view.loadDataWithBaseURL(args.address, args.page, "text/html", "utf-8", null)
    }
  }
}
