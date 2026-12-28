package io.ntnl.exe

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Switch
import android.widget.TextView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.text.DateFormat
import java.util.Date

/**
 * Single-screen eXe Android client: background keep-alive switch, live relay
 * connection phase, Ed25519 device address, hot-reloaded `trust` list, local
 * call statistics, and Android background permissions.
 */
class MainActivity : Activity() {
    private val handler = Handler(Looper.getMainLooper())

    private lateinit var switchEnabled: Switch
    private lateinit var textStatus: TextView
    private lateinit var buttonRetry: Button
    private lateinit var textAddress: TextView
    private lateinit var inputCaller: EditText
    private lateinit var textTrustEmpty: TextView
    private lateinit var listTrust: LinearLayout
    private lateinit var textStats: TextView
    private lateinit var textNotifications: TextView
    private lateinit var textBattery: TextView
    private lateinit var buttonReset: Button
    private lateinit var textFooter: TextView

    private var currentAddress: String = ""
    private var renderedTrustKey: String = ""
    private var lastStatsJson: JSONObject? = null
    private var suppressSwitch = false

    private val poll = object : Runnable {
        override fun run() {
            renderAll()
            handler.postDelayed(this, 1000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        bindViews()

        setSwitchChecked(Prefs.enabled(this))
        switchEnabled.setOnCheckedChangeListener { _, checked ->
            if (suppressSwitch) return@setOnCheckedChangeListener
            Prefs.setEnabled(this, checked)
            if (checked) {
                requestNotificationPermission()
                startForegroundService(
                    Intent(this, ExeForegroundService::class.java)
                        .setAction(ExeForegroundService.ACTION_START),
                )
            } else {
                startService(
                    Intent(this, ExeForegroundService::class.java)
                        .setAction(ExeForegroundService.ACTION_STOP),
                )
            }
            renderAll()
        }

        findViewById<Button>(R.id.button_copy_address).setOnClickListener {
            if (currentAddress.isNotEmpty()) {
                val clipboard = getSystemService(ClipboardManager::class.java)
                clipboard?.setPrimaryClip(ClipData.newPlainText("eXe address", currentAddress))
                toast(getString(R.string.copied))
            }
        }
        findViewById<Button>(R.id.button_share_address).setOnClickListener {
            if (currentAddress.isNotEmpty()) {
                val share = Intent(Intent.ACTION_SEND)
                    .setType("text/plain")
                    .putExtra(Intent.EXTRA_TEXT, currentAddress)
                startActivity(Intent.createChooser(share, getString(R.string.share_title)))
            }
        }
        findViewById<Button>(R.id.button_paste_caller).setOnClickListener {
            val clipboard = getSystemService(ClipboardManager::class.java)
            val pasted = clipboard?.primaryClip?.getItemAt(0)?.coerceToText(this)?.toString()?.trim()
            if (!pasted.isNullOrEmpty()) {
                inputCaller.setText(pasted)
            }
        }
        findViewById<Button>(R.id.button_allow_caller).setOnClickListener {
            val candidate = inputCaller.text.toString().trim()
            if (candidate.isEmpty()) return@setOnClickListener
            val response = JSONObject(ExeCore.nativeTrustAdd(ExeCore.configDir(this), candidate))
            if (response.optBoolean("ok", false)) {
                inputCaller.setText("")
                renderedTrustKey = ""
                toast(getString(R.string.trust_added))
                renderAll()
            } else {
                toast(response.optString("error", "Invalid address"))
            }
        }
        findViewById<Button>(R.id.button_activity).setOnClickListener {
            showActivityDialog()
        }
        findViewById<Button>(R.id.button_notifications).setOnClickListener {
            startActivity(
                Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, packageName),
            )
        }
        findViewById<Button>(R.id.button_battery).setOnClickListener {
            @Suppress("BatteryLife")
            startActivity(
                Intent(
                    Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                    Uri.parse("package:$packageName"),
                ),
            )
        }
        buttonRetry.setOnClickListener {
            Prefs.setEnabled(this, true)
            setSwitchChecked(true)
            startForegroundService(
                Intent(this, ExeForegroundService::class.java)
                    .setAction(ExeForegroundService.ACTION_START),
            )
            renderAll()
        }
        buttonReset.setOnClickListener {
            AlertDialog.Builder(this)
                .setTitle(R.string.reset_identity)
                .setMessage(R.string.reset_confirm)
                .setPositiveButton(android.R.string.ok) { _, _ ->
                    if (!ExeForegroundService.isRunning) {
                        val res = JSONObject(ExeCore.nativeReset(ExeCore.configDir(this)))
                        if (res.optBoolean("ok", false)) {
                            renderedTrustKey = ""
                            toast(getString(R.string.reset_done))
                            renderAll()
                        } else {
                            toast(res.optString("error", "Reset failed"))
                        }
                    }
                }
                .setNegativeButton(android.R.string.cancel, null)
                .show()
        }

        textFooter.text = getString(R.string.footer, BuildConfig.VERSION_NAME)
    }

    override fun onResume() {
        super.onResume()
        setSwitchChecked(Prefs.enabled(this))
        if (Prefs.enabled(this) && !ExeForegroundService.isRunning) {
            startForegroundService(
                Intent(this, ExeForegroundService::class.java)
                    .setAction(ExeForegroundService.ACTION_START),
            )
        }
        handler.post(poll)
    }

    override fun onPause() {
        super.onPause()
        handler.removeCallbacks(poll)
    }

    private fun bindViews() {
        switchEnabled = findViewById(R.id.switch_enabled)
        textStatus = findViewById(R.id.text_status)
        buttonRetry = findViewById(R.id.button_retry)
        textAddress = findViewById(R.id.text_address)
        inputCaller = findViewById(R.id.input_caller)
        textTrustEmpty = findViewById(R.id.text_trust_empty)
        listTrust = findViewById(R.id.list_trust)
        textStats = findViewById(R.id.text_stats)
        textNotifications = findViewById(R.id.text_notifications)
        textBattery = findViewById(R.id.text_battery)
        buttonReset = findViewById(R.id.button_reset)
        textFooter = findViewById(R.id.text_footer)
    }

    private fun setSwitchChecked(value: Boolean) {
        if (switchEnabled.isChecked == value) return
        suppressSwitch = true
        switchEnabled.isChecked = value
        suppressSwitch = false
    }

    private fun renderAll() {
        val configDir = ExeCore.configDir(this)
        val snapshot = try {
            JSONObject(ExeCore.nativeStatus(configDir))
        } catch (error: Throwable) {
            Log.e("ExeMain", "status read failed", error)
            textStatus.text = getString(R.string.status_native_error, error.message ?: "")
            return
        }

        val stats = try {
            JSONObject(ExeCore.nativeStats(configDir, 30))
        } catch (_: Throwable) {
            null
        }
        lastStatsJson = stats

        val phase = snapshot.optJSONObject("phase") ?: JSONObject()
        val phaseName = phase.optString("name", "stopped")
        textStatus.text = when (phaseName) {
            "starting" -> getString(R.string.phase_starting)
            "connecting" -> getString(R.string.phase_connecting, phase.optString("endpoint", ""))
            "online" -> getString(R.string.phase_online, phase.optString("endpoint", ""))
            "reconnecting" -> getString(
                R.string.phase_reconnecting,
                phase.optInt("attempt", 0),
                phase.optString("last_error", ""),
            )
            "failed" -> getString(R.string.phase_failed, phase.optString("message", ""))
            else -> getString(R.string.phase_stopped)
        }

        currentAddress = snapshot.optString("address", "")
        textAddress.text = currentAddress

        buttonRetry.visibility = if (phaseName == "failed") View.VISIBLE else View.GONE
        val running = snapshot.optBoolean("running", false) || ExeForegroundService.isRunning
        buttonReset.visibility = if (phaseName == "stopped" && !running) View.VISIBLE else View.GONE

        val trust = snapshot.optJSONArray("trust") ?: JSONArray()
        val callerStats = buildCallerStatsMap(stats)
        val trustKey = buildString {
            for (i in 0 until trust.length()) {
                val addr = trust.optString(i)
                append(addr).append('|').append(callerStats[addr] ?: "").append('\n')
            }
        }
        if (trustKey != renderedTrustKey) {
            renderedTrustKey = trustKey
            renderTrustList(trust, callerStats)
        }

        val totals = stats?.optJSONObject("totals")
        textStats.text = getString(
            R.string.stats_summary,
            totals?.optLong("all", 0) ?: 0,
            totals?.optLong("last_24h", 0) ?: 0,
            totals?.optLong("ok", 0) ?: 0,
            (totals?.optLong("failed", 0) ?: 0) + (totals?.optLong("cancelled", 0) ?: 0),
            totals?.optLong("rejected", 0) ?: 0,
            totals?.optLong("avg_duration_ms", 0) ?: 0,
        )

        val notificationsGranted = if (Build.VERSION.SDK_INT >= 33) {
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
        textNotifications.text = getString(
            if (notificationsGranted) R.string.permission_granted else R.string.permission_missing,
            getString(R.string.permission_notifications),
        )
        val powerManager = getSystemService(PowerManager::class.java)
        val batteryExempt = powerManager?.isIgnoringBatteryOptimizations(packageName) == true
        textBattery.text = getString(
            if (batteryExempt) R.string.permission_granted else R.string.permission_missing,
            getString(R.string.permission_battery),
        )
    }

    private fun buildCallerStatsMap(stats: JSONObject?): Map<String, String> {
        val result = mutableMapOf<String, String>()
        val list = stats?.optJSONArray("by_caller") ?: return result
        for (i in 0 until list.length()) {
            val item = list.optJSONObject(i) ?: continue
            val caller = item.optString("caller", "")
            if (caller.isEmpty()) continue
            result[caller] = getString(
                R.string.trust_caller_stats,
                item.optLong("total", 0),
                item.optLong("ok", 0),
                item.optLong("failed", 0),
            )
        }
        return result
    }

    private fun renderTrustList(trust: JSONArray, callerStats: Map<String, String>) {
        listTrust.removeAllViews()
        textTrustEmpty.visibility = if (trust.length() == 0) View.VISIBLE else View.GONE
        for (i in 0 until trust.length()) {
            val addr = trust.optString(i)
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, 8, 0, 8)
            }
            val labels = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            labels.addView(
                TextView(this).apply {
                    text = addr
                    typeface = Typeface.MONOSPACE
                    textSize = 12f
                    setTextIsSelectable(true)
                },
            )
            callerStats[addr]?.let { summary ->
                labels.addView(
                    TextView(this).apply {
                        text = summary
                        textSize = 11f
                        alpha = 0.72f
                    },
                )
            }
            val revoke = Button(this).apply {
                text = getString(R.string.revoke)
                setOnClickListener {
                    val res = JSONObject(ExeCore.nativeTrustRemove(ExeCore.configDir(this@MainActivity), addr))
                    if (res.optBoolean("ok", false)) {
                        renderedTrustKey = ""
                        toast(getString(R.string.trust_removed))
                        renderAll()
                    } else {
                        toast(res.optString("error", "Revoke failed"))
                    }
                }
            }
            row.addView(labels)
            row.addView(revoke)
            listTrust.addView(row)
        }
    }

    private fun showActivityDialog() {
        val stats = lastStatsJson
        val lines = mutableListOf<String>()
        val fmt = DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.MEDIUM)

        val calls = stats?.optJSONArray("recent_calls")
        if (calls != null && calls.length() > 0) {
            for (i in 0 until minOf(calls.length(), 20)) {
                val c = calls.optJSONObject(i) ?: continue
                val ts = fmt.format(Date(c.optLong("ts", 0) * 1000L))
                val tool = c.optString("tool", "-").ifEmpty { "-" }
                val outcome = c.optString("outcome", "")
                val dur = c.optLong("duration_ms", 0)
                val caller = shortAddress(c.optString("caller", ""))
                lines += "[$ts] $tool · $outcome (${dur}ms) · $caller"
            }
        }
        val auths = stats?.optJSONArray("auth_events")
        if (auths != null && auths.length() > 0) {
            if (lines.isNotEmpty()) lines += ""
            for (i in 0 until minOf(auths.length(), 15)) {
                val a = auths.optJSONObject(i) ?: continue
                val ts = fmt.format(Date(a.optLong("ts", 0) * 1000L))
                val action = a.optString("action", "")
                val addr = shortAddress(a.optString("address", ""))
                lines += "[$ts] trust:$action · $addr"
            }
        }

        AlertDialog.Builder(this)
            .setTitle(R.string.activity_title)
            .setMessage(if (lines.isEmpty()) getString(R.string.activity_empty) else lines.joinToString("\n"))
            .setPositiveButton(android.R.string.ok, null)
            .show()
    }

    private fun shortAddress(address: String): String =
        if (address.length > 12) "${address.take(6)}…${address.takeLast(4)}" else address

    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
    }

    private fun toast(message: String) {
        Toast.makeText(this, message, Toast.LENGTH_SHORT).show()
    }
}
