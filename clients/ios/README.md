# eXe for iOS

Native SwiftUI + Rust staticlib (`libexe_mobile.a`) client turning an iPhone or iPad into an eXe device.

## Capabilities

- **Zero-pairing Ed25519 / X25519 protocol**: shares `exe-core` and `exe-cli` verbatim. Private keys stay in `Application Support/eXe`; the `shell` workspace lives in `Documents/eXe` (shared with the Files app).
- **`shell`**: runs an **in-process POSIX command engine** (`clients/crates/exe-mobile/src/shell/`, documented in [`docs/MOBILE-SHELL.md`](../../docs/MOBILE-SHELL.md)) because iOS forbids `exec` / `posix_spawn` from sandboxed apps. Includes `open <url>` wired to UIKit.
- **`view_image`**: reads PNG/JPEG/WebP/GIF files up to 4 MiB (relative paths resolve inside `Documents/eXe`).
- **`diagnostics`**: runs the in-process echo self-check and reports platform metadata.
- **Background keep-alive**: while **Enable eXe** is toggled on, holds a `.playback` silent `AVAudioSession` with interruption recovery.

## Build locally

Requirements: Rust (`aarch64-apple-ios` and `aarch64-apple-ios-sim`), Xcode, `xcodegen`.

```sh
cd clients/ios
xcodegen generate
open eXe.xcodeproj   # select your signing team, then Run
```

Simulator dev loop:

```sh
sh clients/ios/run-sim.sh "iPhone 17"
```

Prebuilt **unsigned** IPAs (`exe-app-ios-aarch64.ipa`) are attached to GitHub Releases; re-sign with Sideloadly, AltStore, or Xcode to install on a device.
