# 原生桌面客户端（默认 Client）

个人电脑上，eXe 的**默认客户端是各平台原生编写的桌面应用**：常驻系统托盘（状态栏），点击托盘图标弹出轻量状态与快捷操作面板，并可打开完整原生控制面板。

每个平台都用对应操作系统的原生语言和官方 UI SDK 编写，不包 Electron/WebView，界面会随着系统 SDK 与操作系统版本演进而自动更新：

| 平台 | 目录 | 原生语言与 SDK | 系统托盘与弹出 UI | 系统权限检测与唤起 |
|---|---|---|---|---|
| **macOS** | `clients/macos/` | **Swift + SwiftUI + AppKit** | `MenuBarExtra` (`.menuBarExtraStyle(.window)`) 原生状态栏弹窗 | 屏幕录制 (`CGRequestScreenCaptureAccess`)、辅助功能 (`AXIsProcessTrustedWithOptions` 弹窗)、输入监控 (`CGRequestListenEventAccess`)、自动化 (System Events)、完全磁盘访问；支持「试一下」实测 |
| **Windows** | `clients/windows/` | **C# + WPF (.NET 9 `ThemeMode="System"`)** | `NotifyIcon` 托盘图标 + 右下角原生 Fluent 快捷面板 | 交互式桌面会话、实测屏幕采集、管理员 UAC 状态与一键 `runas` 提权、开机自启注册表、防火墙/隐私系统设置 |
| **Linux** | `clients/linux/` | **C + GTK4 + libadwaita** | 原生 `GDBus` `org.kde.StatusNotifierItem` + 快捷控制窗口 | Wayland/X11 会话、XDG Desktop Portal (`ScreenCast`) 检测与唤起、`/dev/uinput`、密钥 `0600` 一键修复、XDG Autostart |

## 单一事实源：App 只做托管与呈现

桌面客户端**不是第二套协议实现**：加密、签名、SSE 中继与命令执行仍然完全由内置的 `exe` 核心二进制完成。桌面 App 负责：

1. **托管 `exe run` 进程**：启动时自动生成本机密钥（`exe init`），注入 `EXE_HOSTED_BY_APP=1` 让核心自动升级无缝交接，关闭窗口收到托盘不中断在线状态；支持一键从旧 CLI 后台服务（launchd / schtasks / systemd）接手。
2. **授权管理与授权变更记录**：所有增删调用方走 `exe trust --source app` / `exe untrust --source app`，写入 `~/.config/exe/auth-events.jsonl` 并热生效。
3. **调用统计**：读取 `exe stats --json`（源自本地有界 `~/.config/exe/call-events.jsonl`），呈现累计调用、24h/7d 活跃、成功/失败/取消/验签拒绝数、平均耗时、按工具与调用方分布及最近调用流水。
4. **系统权限检测与授权唤起**：主动检测各平台桌面控制所需的系统权限与辅助 CLI（`agent-browser` / `agent-desktop`），缺失时在托盘与控制面板醒目提示并直接唤起系统原生授权。

## 本地构建

```sh
# macOS → dist/eXe.app（内置 exe 二进制，固定 Bundle ID: io.ntnl.exe）
scripts/build-app.sh
open dist/eXe.app

# Windows (PowerShell) → dist/windows-x86_64/eXe.exe（内置 bin/exe.exe）
./scripts/build-windows-app.ps1

# Linux (需要 libgtk-4-dev libadwaita-1-dev libjson-glib-dev) → dist/linux-x86_64/exe-app
./scripts/build-linux-app.sh
```

## 无头服务器与容器

无图形会话的服务器与容器继续使用裸 CLI：

```sh
curl -fsSL https://exe.ntnl.io/install.sh | sh
exe
exe stats
```
