package io.ntnl.exe

import android.content.Context
import java.io.File

/**
 * JNI bridge into `libexe_mobile.so`. The native side runs the shared eXe
 * Ed25519/X25519 protocol, blind-relay SSE stream, local audit log, and
 * `/system/bin/sh` execution runtime.
 */
object ExeCore {
    init {
        System.loadLibrary("exe_mobile")
    }

    fun configDir(context: Context): String =
        File(context.filesDir, "config").apply { mkdirs() }.absolutePath

    fun workDir(context: Context): String =
        File(context.filesDir, "workspace").apply { mkdirs() }.absolutePath

    @JvmStatic
    external fun nativeStart(configDir: String, workDir: String, deviceInfoJson: String): Boolean

    @JvmStatic
    external fun nativeStop()

    @JvmStatic
    external fun nativeStatus(configDir: String): String

    @JvmStatic
    external fun nativeTrustAdd(configDir: String, address: String): String

    @JvmStatic
    external fun nativeTrustRemove(configDir: String, address: String): String

    @JvmStatic
    external fun nativeStats(configDir: String, recentLimit: Int): String

    @JvmStatic
    external fun nativeReset(configDir: String): String

    @JvmStatic
    external fun nativeVersion(): String
}
