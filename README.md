# eXe (Executable)

给任何 harness 一副手：接上一个 MCP，它就能操作你名下的所有设备——
执行 `shell`、读设备上的图片。身份只是一把 **Ed25519** 密钥，**公钥就是地址**。
人在调用方填设备地址、在设备上填调用方地址，此后云端投递的每一次调用都要通过设备本地
`trust` 列表里的地址验证，结果用同一把密钥派生的 X25519 封装后回传，云端只做信封中转。

> **术语**：**调用方**是产生调用的一方。**控制台**只是它的一个实现——`exe.ntnl.io` 上那个
> 浏览器应用；另一台跑 `exe mcp` 的机器、一个自研 agent，都是同等资格的调用方。

## 拓扑

调用方与设备之间**没有网络边**：两边都只连中继，方向永远由调用方发起，设备也没有「回调调用方」这条路。
把两者绑在一起的不是网络，而是设备 `trust` 里的那一行地址——由人写上去，中继那份副本只能让投递变少。

```mermaid
flowchart LR
  C["调用方 caller<br/>私钥在端侧，签出调用<br/>—<br/>控制台 exe.ntnl.io<br/>exe mcp（agent 主机）<br/>自研 agent<br/>托管调用方"]
  R["中继 relay<br/>Cloudflare Workers<br/>exe.ntnl.io · exe.ntnl.top<br/>—<br/>D1 队列与状态 · R2 附件<br/>只存信封，读不懂内容"]
  D["设备 device<br/>私钥在设备，执行调用<br/>—<br/>macOS · Linux · Windows<br/>Android · iOS"]
  C -->|"(1) 投递调用信封（自签）"| R
  R -->|"(2) SSE 下发（1 秒取件）"| D
  D -.->|"(3) 回执 / 密封结果"| R
  R -.->|"(4) 取回信封，解封后 ack"| C
  C -.->|"(5) trust 授权：人写地址<br/>不是网络边，不经云端"| D
```

| # | 方向 | 传输 | 走什么 | 谁验谁 |
|---|---|---|---|---|
| (1) | 调用方 → 中继 | HTTPS，每次请求自签 | `POST /api/devices/{address}/calls` 投递调用信封 | 中继验签 + 时间窗 ±300 s |
| (2) | 中继 → 设备 | SSE 长连接，1 秒在 D1 里取一次件 | `GET /v1/devices/{address}/stream` 下发同一封信封 | 设备验签：`caller` 必须在 `trust` 里 |
| (3) | 设备 → 中继 | HTTPS，自签 | `received` 回执、密封 `result`，装不进一行时先传 `blob` | 中继只核 `call_id` 幂等，不解密 |
| (4) | 中继 → 调用方 | HTTPS，自签 | 状态与信封；调用方本地解封后 `ack`，中继立刻删掉这一行 | 调用方自己解封验签 |
| (5) | 调用方 ⇢ 设备 | **没有这条边** | 只有人写下的那两处地址 | 设备的 `trust` 是唯一权威 |

于是「调用者 / 被调用者」只有一层含义：**调用方是签得出这台设备接受的签名的地址，设备是执行并
签回结果的地址**。中继两侧看到的都只是地址、密文和签名——它不知道谁是谁，也不该知道。

- 设计约束：[`docs/SOUL.md`](docs/SOUL.md)
- 线协议：[`docs/PROTOCOL.md`](docs/PROTOCOL.md)
- 威胁模型与托管等级：[`docs/THREAT-MODEL.md`](docs/THREAT-MODEL.md)
- 中继传输决策（为什么是 SSE + D1 轮询）：[`docs/RELAY.md`](docs/RELAY.md)

## 组成

| 目录 | 东西 | 技术栈 |
|---|---|---|
| `worker/` | CF Worker：设备自登记、SSE 投递、结果收取、调用方 API | TypeScript（Workers native）+ D1 |
| `console/` | 控制台 GUI（Pages），无登录 | React + Vite + shadcn |
| `clients/crates/exe-core` | 协议 / 密码学（无平台假设） | Rust |
| `clients/crates/exe-cli` | 桌面 binary：既当设备，也当调用方（`exe mcp`） | Rust |
| `clients/crates/exe-mobile` | 移动端共享核心（JNI / C ABI + iOS 应用内 POSIX shell 引擎） | Rust |
| `clients/android/` | Android 原生应用（前台服务保活、信任管理、统计、`/system/bin/sh`） | Rust + Kotlin |
| `clients/ios/` | iOS 原生应用（SwiftUI、Files 共享工作区、应用内 POSIX shell） | Rust + SwiftUI |
| `clients/macos/` | macOS 原生桌面客户端（默认）：托盘弹窗、控制面板、授权与权限 | Swift + SwiftUI |
| `clients/windows/` | Windows 原生桌面客户端（默认）：托盘弹窗、控制面板、授权与权限 | C# + WPF (.NET 9 Fluent) |
| `clients/linux/` | Linux 原生桌面客户端（默认）：D-Bus 托盘弹窗、控制面板、授权与权限 | C + GTK4 + libadwaita |

## 把这台机器当作设备

个人电脑（macOS / Windows / Linux 桌面）默认使用**原生桌面客户端**（在 `https://exe.ntnl.io` 或 GitHub Releases 下载）：
启动后常驻系统托盘，点击托盘弹出快捷状态面板，控制面板统一提供**授权管理与记录、调用统计、系统权限检测与授权唤起**以及 MCP 配置（见 [`docs/APP.md`](docs/APP.md)）。

无头服务器或容器使用 CLI：

```sh
curl -fsSL https://exe.ntnl.io/install.sh | sh   # Windows: irm https://exe.ntnl.io/install.ps1 | iex
exe                       # 建钥匙 → 装后台服务 → 启动 → 回报中继是否看得见
exe --trust <调用方地址>   # 同一件事，外加允许一个调用方
exe status                # 地址、调用方名单、服务状态、中继视角、日志路径
exe stats                 # 本地调用统计与授权变更记录（支持 --json）
exe logs -f               # 服务没有终端，失败只能在这里看见
```

没有配对码，也没有需要批准的请求：信任的两个方向都是**填地址**。
`exe` 是幂等的，出问题第一个该敲的就是它。

设备默认常驻：Linux 写 `systemd --user`（并尝试 `enable-linger`），macOS 写 LaunchAgent
（必须在用户的 GUI 会话里，桌面才看得见），Windows 写登录触发的计划任务。
容器里没有 supervisor，那里用 `exe run` 前台跑。

## 用一个 MCP 连接操作所有设备

任何支持 MCP 的 harness（Claude Code、Codex、Cursor、自研 agent）都能用同一套工具，
不需要任何平台账号——调用方的身份就是它的私钥：

```sh
# 在跑 agent 的那台机器上
exe mcp init                 # 创建调用方密钥（~/.config/exe/mcp.toml），打印它的地址
#   把该地址加到每台设备： exe trust <地址>
claude mcp add exe -- exe mcp
```

`~/.config/exe/mcp.toml` 里写设备名与地址：

```toml
tool_prefix = "exe"
[devices]
macmini = "<设备地址>"
phone   = "<设备地址>"
```

| 工具 | 做什么 |
|---|---|
| `exe_devices` | 列出设备，以及它们是否已登记、是否在线 |
| `exe_bash` | 在**远端设备**上执行 shell（`device` / `command` / `cwd` / `env` / `timeout_seconds`） |
| `exe_image` | 原生读设备上的图片（PNG/JPEG/WebP/GIF，≤ 4 MiB），作为图片交给模型 |
| `exe_diagnostics` | 非侵入式检查远端设备 shell 以及 `agent-browser` / `agent-desktop` 安装状态与指引 |

工具名带前缀是刻意的：harness 把所有 server 的工具拍平成一张表，而每个 agent 本来就有
自己的 `bash`；裸名会被内建工具或先到的 server 遮蔽。

需要操作远端浏览器或桌面应用时，eXe 不单独维护专用工具，直接引导在设备上安装独立 CLI，由 `exe_bash` 调用、截图交给 `exe_image` 查看：

```sh
# macOS（其他平台见各自 GitHub Releases 或 npm install -g）
brew install agent-browser agent-desktop
```

`exe` 初始化和 `exe doctor` 会自动检查这两者的安装状态并给出安装提示。

## 在 DeepSeek Harness 里用

eXe 的执行面不只给 MCP：DeepSeek Harness（dsh）用户可以直接装一个插件，核心工具
（`exe_devices` / `exe_bash` / `exe_image` / `exe_diagnostics`）就跑在 harness 进程里——不用 Rust 二进制、
不绕 MCP，截图作为图片交给模型：

```sh
dsh plugin --profile web add dsh-plugin-exe
```

它读的是这台机器上 `exe mcp` 已经在用的那把调用方钥匙（`~/.config/exe/mcp.toml`），
所以设备上已经信任过的地址不用改。

侧边栏还会多出一页 **eXe**：本机调用方地址（抄到别的设备上 `exe trust` 用）、
这台机器作为设备信任谁，以及它够得着的设备清单——两条配置方向都能在这一页里改。源码与配置说明见
[`plugins/dsh/README.md`](plugins/dsh/README.md)，发布走 `dsh-v*` 标签（npm trusted publishing）。

## 发布

客户端二进制在 GitHub Releases 上，控制台的「下载客户端」指向最新一版；安装脚本随发布一起
发（`/download/install.sh`，再由 `/install.sh` 转发）。macOS / Windows / Linux 原生桌面客户端（内置 `exe` 内核）以及 Android APK 与 iOS 未签名 IPA 均随每次 Release 发布，详见 [`docs/APP.md`](docs/APP.md) 与 [`docs/MOBILE-SHELL.md`](docs/MOBILE-SHELL.md)。

设备会自己往前走：每小时验一次签名过的 `manifest.json`，比自己的新就装，装完交给
supervisor 重启，活过 90 秒才算数——站不住就把上一版换回来并把那个版本拉黑。
设计、失败路径与发布密钥见 [`docs/UPDATE.md`](docs/UPDATE.md)。

服务端部署、控制台开发与产物构建见 [`docs/DEPLOY.md`](docs/DEPLOY.md)。
