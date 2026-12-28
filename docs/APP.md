# 原生桌面与移动客户端（默认 Client）

个人电脑与移动设备上，eXe 的**默认客户端是各平台原生编写的应用**：
- **桌面端**（macOS / Windows / Linux）常驻系统托盘（状态栏），点击托盘图标弹出轻量状态与快捷操作面板，并可打开完整原生控制面板。
- **移动端**（Android / iOS）通过共享的 Rust 核心 `clients/crates/exe-mobile`（JNI / C ABI）复用同一套加密、签名、SSE 中继与本地审计管线，提供本机地址、信任调用方热授权/撤销、调用统计与保活控制。

每个平台都用对应操作系统的原生语言和官方 UI SDK 编写，不包 Electron/WebView：

| 平台 | 目录 | 原生语言与 SDK | 运行形态与保活 | 执行面与权限 |
|---|---|---|---|---|
| **macOS** | `clients/macos/` | **Swift + SwiftUI + AppKit** | `MenuBarExtra` (`.menuBarExtraStyle(.window)`) 原生状态栏弹窗 | 屏幕录制 / 辅助功能 / 输入监控 / 自动化 / 完全磁盘访问检测与唤起 |
| **Windows** | `clients/windows/` | **C# + WPF (.NET 9 `ThemeMode="System"`)** | `NotifyIcon` 托盘图标 + 右下角原生 Fluent 快捷面板 | 交互式桌面、屏幕采集、UAC 提权、开机自启与隐私系统设置 |
| **Linux** | `clients/linux/` | **C + GTK4 + libadwaita** | 原生 `GDBus` `org.kde.StatusNotifierItem` + 快捷控制窗口 | Wayland/X11、XDG Desktop Portal、`/dev/uinput`、密钥 `0600` 修复与 XDG Autostart |
| **Android** | `clients/android/` | **Kotlin + Android Views + Rust JNI (`libexe_mobile.so`)** | `ForegroundService`（`dataSync`）+ `PARTIAL_WAKE_LOCK` + `AlarmManager` 5 分钟看门狗 + `BOOT_COMPLETED` 自启 | `/system/bin/sh` 在应用专属 `files/workspace/` 执行 `shell`、`view_image`、`diagnostics`；私钥隔离在 `files/config/` |
| **iOS** | `clients/ios/` | **Swift + SwiftUI + Rust staticlib (`libexe_mobile.a`)** | 前台防息屏（`isIdleTimerDisabled`）+ 后台 `UIApplication.beginBackgroundTask` 与在途任务静默音轨保活 | 沙盒禁止 `fork`/`exec`，内置应用内 POSIX 命令引擎（见 [`docs/MOBILE-SHELL.md`](MOBILE-SHELL.md)）；工作目录 `Documents/eXe` 暴露给 Files App，私钥隔离在 `Application Support/eXe` |

## 单一事实源：App 只做托管与呈现

桌面客户端**不是第二套协议实现**：加密、签名、SSE 中继与命令执行仍然完全由内置的 `exe` 核心二进制完成。桌面 App 负责：

1. **托管 `exe run` 进程**：启动时自动生成本机密钥（`exe init`），注入 `EXE_HOSTED_BY_APP=1` 让核心自动升级无缝交接，关闭窗口收到托盘不中断在线状态；支持一键从旧 CLI 后台服务（launchd / schtasks / systemd）接手。
2. **授权管理与授权变更记录**：所有增删调用方走 `exe trust --source app` / `exe untrust --source app`，写入 `~/.config/exe/auth-events.jsonl` 并热生效。
3. **调用统计**：读取 `exe stats --json`（源自本地有界 `~/.config/exe/call-events.jsonl`），呈现累计调用、24h/7d 活跃、成功/失败/取消/验签拒绝数、平均耗时、按工具与调用方分布及最近调用流水。
4. **系统权限检测与授权唤起**：主动检测各平台桌面控制所需的系统权限与辅助 CLI（`agent-browser` / `agent-desktop`），缺失时在托盘与控制面板醒目提示并直接唤起系统原生授权。

## 移动端（Android / iOS）边界与说明

- **完全复用 `exe-core` 与 `exe-cli` 中继管线**：`exe-mobile` 以 `RunOptions` 复用 `exe::run::run_with_options`（多入口测速、SSE 长连接、端到端双层加解密、本地有界 `auth-events.jsonl` / `call-events.jsonl` 审计与信任热重载），禁用进程自更新与登录 Shell 探测。
- **目录与私钥隔离**：工作目录与密钥目录物理隔离（Android 为 `files/workspace` vs `files/config`；iOS 为 `Documents/eXe` vs `Application Support/eXe`），避免通过 `shell` 或 Files App 意外暴露 Ed25519 私钥。
- **iOS 分发**：GitHub Release 提供未签名 `exe-app-ios-aarch64.ipa`（可使用 AltStore / SideStore / Sideloadly 或 Xcode 个人开发者证书重签安装），也可直接用 `clients/ios/run-sim.sh` 在模拟器运行调试。
- **Android 分发**：GitHub Release 提供可直接侧载安装的 `exe-app-android-aarch64.apk`（支持 arm64-v8a，Android 8.0+ / API 26+）。

## 本地构建

```sh
# macOS → dist/eXe.app（内置 exe 二进制，固定 Bundle ID: io.ntnl.exe）
scripts/build-app.sh
open dist/eXe.app

# Windows (PowerShell) → dist/windows-x86_64/eXe.exe（内置 bin/exe.exe）
./scripts/build-windows-app.ps1

# Linux (需要 libgtk-4-dev libadwaita-1-dev libjson-glib-dev) → dist/linux-x86_64/exe-app
./scripts/build-linux-app.sh

# Android → clients/android/app/build/outputs/apk/release/app-release.apk
cd clients && cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build -p exe-mobile --release
cd android && ./gradlew assembleRelease

# iOS 模拟器（需要 Xcode + xcodegen）
clients/ios/run-sim.sh
```

## 无头服务器与容器

无图形会话的服务器与容器继续使用裸 CLI：

```sh
curl -fsSL https://exe.ntnl.io/install.sh | sh
exe
exe stats
```
