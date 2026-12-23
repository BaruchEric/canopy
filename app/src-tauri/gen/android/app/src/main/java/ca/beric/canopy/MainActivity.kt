package ca.beric.canopy

import android.content.Intent
import android.content.res.Configuration
import android.os.Bundle
import android.system.Os
import android.view.View
import android.webkit.CookieManager
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.WebViewFeature
import java.io.File

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // A web view without message listeners hands every frame's message to the app as if the
    // main frame sent it, so a frame from another origin could call the app's commands. The
    // Rust side reads this variable when the app starts and then opens only a page that says
    // why canopy will not run. It must be set before super.onCreate starts the Rust side. A
    // debug build also takes a marker file in its cache folder, so a check can try the refusal
    // on a web view that is new enough.
    val tooOld = !WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER) ||
      (BuildConfig.DEBUG && File(cacheDir, "old-webview").exists())
    if (tooOld) {
      Os.setenv("CANOPY_APP_OLD_WEBVIEW", "1", true)
    }
    // Android gives an activity it makes again, after it ended the app in the background or
    // from the list of recent apps, the intent of its first start. The link or the notice in
    // it was opened back then, so it must not be opened again. A new one comes to onNewIntent.
    val again = savedInstanceState != null ||
      intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    if (again) {
      intent = Intent(Intent.ACTION_MAIN)
    }
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Android draws an app under the status bar, the navigation bar and the keyboard. The
    // page is a web page with its top bar at the top edge and its message box at the foot,
    // so the web view is kept clear of all three. The keyboard's inset arrives here because
    // the manifest asks for adjustResize.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val clear = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or
          WindowInsetsCompat.Type.displayCutout() or
          WindowInsetsCompat.Type.ime()
      )
      view.setPadding(clear.left, clear.top, clear.right, clear.bottom)
      WindowInsetsCompat.CONSUMED
    }
  }

  // The manifest keeps the activity through a change from light to dark, so nothing else draws
  // the bars again while they follow the system.
  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    Bars.draw(this)
  }

  // The web view writes a new cookie to the disk only some seconds after it came. A session at
  // a gate is one, and Android may end an app that left the screen without another word.
  override fun onPause() {
    super.onPause()
    CookieManager.getInstance().flush()
  }

  // An activity made again gets its new link or notice here before the shell has registered
  // the plugins that read it. They then take it from the activity's intent.
  override fun onNewIntent(intent: Intent) {
    setIntent(intent)
    super.onNewIntent(intent)
  }
}
