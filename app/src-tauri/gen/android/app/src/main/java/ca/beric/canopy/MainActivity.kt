package ca.beric.canopy

import android.os.Bundle
import android.system.Os
import android.view.View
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
}
