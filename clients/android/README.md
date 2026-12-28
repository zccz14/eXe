# eXe for Android

Native Kotlin + Rust JNI (`libexe_mobile.so`) client turning an Android phone into an eXe device.

## Capabilities

- **Zero-pairing Ed25519 / X25519 protocol**: shares `exe-core` and `exe-cli` verbatim. Copy this device's address into your caller (`exe.ntnl.io`, `exe mcp`, or Cybion), and add trusted caller addresses in-app with hot reload.
- **`shell`**: executes commands through `/system/bin/sh` inside the app sandbox (`filesDir/workspace`), with process-group cleanup on timeout or cancellation.
- **`view_image`**: reads PNG/JPEG/WebP/GIF files up to 4 MiB (relative paths resolve inside `filesDir/workspace`).
- **`diagnostics`**: runs a non-invasive shell check and reports mobile capability status.
- **Background stability**: `specialUse` foreground service + `PARTIAL_WAKE_LOCK` + 15-minute `AlarmManager` watchdog (`ExeWatchdogReceiver`) + `BootReceiver` (`BOOT_COMPLETED` / `MY_PACKAGE_REPLACED`) + `onTaskRemoved` re-arm.

## Build locally

Requirements: Rust (`aarch64-linux-android`), `cargo-ndk`, JDK 17+, Android SDK 35, NDK `27.2.12479018`.

```sh
cd clients/android
ANDROID_HOME=<sdk> ANDROID_NDK_HOME=<sdk>/ndk/27.2.12479018 ./gradlew :app:assembleDebug
```

Optional release signing environment variables: `EXE_ANDROID_KEYSTORE` (PKCS12), `EXE_ANDROID_KEYSTORE_PASSWORD`, `EXE_ANDROID_KEY_ALIAS`, `EXE_ANDROID_KEY_PASSWORD`. When omitted, `:app:assembleRelease` falls back to debug signing so sideloading works out of the box.
