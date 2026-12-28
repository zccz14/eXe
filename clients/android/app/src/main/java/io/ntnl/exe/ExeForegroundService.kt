package io.ntnl.exe

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import org.json.JSONObject

/**
 * Foreground service hosting the eXe native engine. Holds a partial WakeLock
 * and schedules a periodic watchdog so Doze and OEM task killers do not drop
 * the outbound SSE stream while the user has eXe enabled.
 */
class ExeForegroundService : Service() {
    companion object {
        private const val TAG = "ExeForegroundService"
        const val ACTION_START = "io.ntnl.exe.action.START"
        const val ACTION_STOP = "io.ntnl.exe.action.STOP"
        const val CHANNEL_ID = "exe_device_status"
        private const val NOTIFICATION_ID = 1
        private const val WAKELOCK_TAG = "eXe:wakelock"

        @Volatile
        var isRunning = false
            private set

        @Volatile
        private var wakeLock: PowerManager.WakeLock? = null
    }

    override fun onCreate() {
        super.onCreate()
        createChannel()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopDevice()
                return START_NOT_STICKY
            }

            else -> {
                if (!Prefs.enabled(this)) {
                    stopSelf()
                    return START_NOT_STICKY
                }
                startDevice()
            }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        ExeCore.nativeStop()
        releaseWakeLock()
        isRunning = false
        super.onDestroy()
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (Prefs.enabled(this)) {
            try {
                startForegroundService(
                    Intent(this, ExeForegroundService::class.java).setAction(ACTION_START),
                )
            } catch (error: Exception) {
                Log.w(TAG, "could not re-arm eXe after task removal", error)
            }
        }
        super.onTaskRemoved(rootIntent)
    }

    private fun startDevice() {
        startForegroundCompat()
        acquireWakeLock()
        ExeWatchdogReceiver.schedule(this)
        if (isRunning) return
        val started = try {
            ExeCore.nativeStart(
                ExeCore.configDir(this),
                ExeCore.workDir(this),
                deviceInfoJson(),
            )
        } catch (error: Throwable) {
            Log.e(TAG, "nativeStart failed", error)
            false
        }
        isRunning = started
        if (!started) {
            releaseWakeLock()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun stopDevice() {
        Prefs.setEnabled(this, false)
        ExeCore.nativeStop()
        isRunning = false
        ExeWatchdogReceiver.cancel(this)
        releaseWakeLock()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        val power = getSystemService(PowerManager::class.java) ?: return
        wakeLock = power
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKELOCK_TAG)
            .apply {
                setReferenceCounted(false)
                acquire()
            }
    }

    private fun releaseWakeLock() {
        wakeLock?.let { lock -> if (lock.isHeld) lock.release() }
        wakeLock = null
    }

    private fun startForegroundCompat() {
        val notification = buildNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun deviceInfoJson(): String = JSONObject().apply {
        put("hostname", "${Build.MANUFACTURER} ${Build.MODEL}".trim())
        put(
            "platform",
            "android ${Build.VERSION.RELEASE} (${Build.SUPPORTED_ABIS.firstOrNull() ?: "arm64-v8a"})",
        )
        put("version", BuildConfig.VERSION_NAME)
    }.toString()

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notification_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.notification_channel_description)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildNotification(): Notification {
        val contentIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, ExeForegroundService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentTitle(getString(R.string.notification_title))
            .setContentText(getString(R.string.notification_text))
            .setOngoing(true)
            .setContentIntent(contentIntent)
            .addAction(
                Notification.Action.Builder(
                    null,
                    getString(R.string.notification_stop),
                    stopIntent,
                ).build(),
            )
            .build()
    }
}
