package ca.beric.canopy

import android.app.Activity
import android.content.res.Configuration
import android.graphics.drawable.ColorDrawable
import androidx.core.view.WindowCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin

@InvokeArg
class BarsArgs {
  var dark: Boolean = false
  /** The color as 0xRRGGBB. */
  var color: Int = 0
}

/** The strips behind the status bar and the navigation bar, and the icons on them. */
object Bars {
  /** What the page in the window asked for, or null for the system's own scheme. */
  @Volatile private var asked: BarsArgs? = null

  fun ask(activity: Activity, bars: BarsArgs?) {
    asked = bars
    draw(activity)
  }

  /** Draws them again, as after the system went from light to dark. Call it on the main thread. */
  fun draw(activity: Activity) {
    val bars = asked
    val night = activity.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
    val dark = bars?.dark ?: (night == Configuration.UI_MODE_NIGHT_YES)
    val color = bars?.let { it.color or OPAQUE } ?: activity.getColor(R.color.canopy_window)
    val window = activity.window
    window.setBackgroundDrawable(ColorDrawable(color))
    val icons = WindowCompat.getInsetsController(window, window.decorView)
    icons.isAppearanceLightStatusBars = !dark
    icons.isAppearanceLightNavigationBars = !dark
  }

  private const val OPAQUE = 0xFF shl 24
}

/** Has the bars follow the theme of the page in the window. Only bars.rs calls these. */
@TauriPlugin
class BarsPlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun page(invoke: Invoke) {
    val args = invoke.parseArgs(BarsArgs::class.java)
    activity.runOnUiThread { Bars.ask(activity, args) }
    invoke.resolve()
  }

  @Command
  fun system(invoke: Invoke) {
    activity.runOnUiThread { Bars.ask(activity, null) }
    invoke.resolve()
  }
}
