package io.ntnl.exe

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/** Restarts eXe after device reboot or package replacement while enabled. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action
        if (action != Intent.ACTION_BOOT_COMPLETED && action != Intent.ACTION_MY_PACKAGE_REPLACED) {
            return
        }
        if (!Prefs.enabled(context)) return
        try {
            context.startForegroundService(
                Intent(context, ExeForegroundService::class.java)
                    .setAction(ExeForegroundService.ACTION_START),
            )
        } catch (error: Exception) {
            Log.w("ExeBootReceiver", "could not restart eXe after boot", error)
        }
    }
}
