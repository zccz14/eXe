package io.ntnl.exe

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/**
 * Periodic alarm bringing `ExeForegroundService` back when aggressive OEM
 * builds tear the service down despite `START_STICKY`.
 */
class ExeWatchdogReceiver : BroadcastReceiver() {
    companion object {
        private const val TAG = "ExeWatchdog"
        private const val INTERVAL_MS = 15 * 60 * 1000L

        fun schedule(context: Context) {
            val alarm = context.getSystemService(AlarmManager::class.java) ?: return
            alarm.setInexactRepeating(
                AlarmManager.ELAPSED_REALTIME,
                INTERVAL_MS,
                INTERVAL_MS,
                intent(context),
            )
        }

        fun cancel(context: Context) {
            val alarm = context.getSystemService(AlarmManager::class.java) ?: return
            alarm.cancel(intent(context))
        }

        private fun intent(context: Context): PendingIntent = PendingIntent.getBroadcast(
            context,
            0,
            Intent(context, ExeWatchdogReceiver::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    override fun onReceive(context: Context, intent: Intent) {
        if (!Prefs.enabled(context)) {
            cancel(context)
            return
        }
        if (ExeForegroundService.isRunning) return
        Log.i(TAG, "eXe service is not running; restarting it")
        try {
            context.startForegroundService(
                Intent(context, ExeForegroundService::class.java)
                    .setAction(ExeForegroundService.ACTION_START),
            )
        } catch (error: Exception) {
            Log.w(TAG, "could not restart eXe service", error)
        }
    }
}
