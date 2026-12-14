import AppKit
import SwiftUI

// MARK: - Menu Bar Popover

struct TrayPopoverView: View {
    @EnvironmentObject private var supervisor: DeviceSupervisor
    @EnvironmentObject private var store: ConfigStore
    @EnvironmentObject private var stats: StatsStore
    @EnvironmentObject private var permissions: PermissionsModel
    @EnvironmentObject private var navigation: AppNavigation
    @Environment(\.openWindow) private var openWindow
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Circle()
                    .fill(statusColor)
                    .frame(width: 9, height: 9)
                VStack(alignment: .leading, spacing: 1) {
                    Text("eXe").font(.headline)
                    Text(supervisor.statusLine)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button {
                    supervisor.restart()
                } label: {
                    Image(systemName: supervisor.isRunning ? "arrow.clockwise" : "play.fill")
                }
                .help(supervisor.isRunning ? "重启设备" : "启动设备")
                Button {
                    supervisor.stop()
                } label: {
                    Image(systemName: "stop.fill")
                }
                .disabled(!supervisor.isRunning)
                .help("停止设备")
            }

            Divider()

            if let address = store.device?.address {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("设备地址").font(.caption).foregroundStyle(.secondary)
                        Text(Base58.short(address))
                            .font(.system(.callout, design: .monospaced))
                    }
                    Spacer()
                    Button(copied ? "已复制" : "复制") {
                        copyToPasteboard(address)
                        copied = true
                        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                    }
                    .controlSize(.small)
                }
            }

            HStack(spacing: 8) {
                MiniMetric(title: "总调用", value: "\(stats.report.totals.all)")
                MiniMetric(title: "24h", value: "\(stats.report.totals.last24h)")
                MiniMetric(title: "已授权", value: "\(store.device?.trust.count ?? 0)")
                MiniMetric(
                    title: "已拒绝",
                    value: "\(stats.report.totals.rejected)",
                    highlight: stats.report.totals.rejected > 0 ? .orange : nil
                )
            }

            if permissions.missingCount > 0 {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.shield.fill")
                        .foregroundStyle(.orange)
                    Text("有 \(permissions.missingCount) 项系统权限未开启")
                        .font(.caption)
                    Spacer()
                    Button("去授权") {
                        openPanel(.permissions)
                    }
                    .controlSize(.small)
                }
                .padding(8)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color.orange.opacity(0.12)))
            } else {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.shield.fill")
                        .foregroundStyle(.green)
                    Text("系统权限检查正常（已授 \(permissions.grantedCount)/\(Permission.allCases.count)）")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Divider()

            HStack {
                Button("打开控制面板") {
                    openPanel(.device)
                }
                .buttonStyle(.borderedProminent)
                Spacer()
                Button("退出") {
                    supervisor.stop()
                    NSApplication.shared.terminate(nil)
                }
            }
        }
        .padding(14)
        .frame(width: 340)
    }

    private var statusColor: Color {
        if supervisor.needsHandover { return .orange }
        return supervisor.isRunning ? .green : .secondary
    }

    private func openPanel(_ section: PanelSection) {
        navigation.selection = section
        openWindow(id: "control-panel")
        NSApp.activate(ignoringOtherApps: true)
    }
}

private struct MiniMetric: View {
    let title: String
    let value: String
    var highlight: Color? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.caption2).foregroundStyle(.secondary)
            Text(value)
                .font(.system(.callout, design: .rounded).weight(.semibold))
                .foregroundStyle(highlight ?? .primary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 6)
        .padding(.horizontal, 8)
        .background(RoundedRectangle(cornerRadius: 6).fill(Color(nsColor: .controlBackgroundColor)))
    }
}

// MARK: - Main Control Panel (Native NavigationSplitView)

struct ControlPanelView: View {
    @EnvironmentObject private var navigation: AppNavigation
    @EnvironmentObject private var permissions: PermissionsModel
    @EnvironmentObject private var stats: StatsStore
    @EnvironmentObject private var store: ConfigStore

    var body: some View {
        NavigationSplitView {
            List(PanelSection.allCases, selection: $navigation.selection) { section in
                HStack {
                    Label(section.title, systemImage: section.icon)
                    Spacer()
                    if section == .permissions, permissions.missingCount > 0 {
                        Text("\(permissions.missingCount)")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(Capsule().fill(Color.orange.opacity(0.2)))
                            .foregroundStyle(.orange)
                    } else if section == .auth {
                        Text("\(store.device?.trust.count ?? 0)")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
                .tag(section)
            }
            .listStyle(.sidebar)
            .navigationSplitViewColumnWidth(min: 170, ideal: 195)
        } detail: {
            Group {
                switch navigation.selection {
                case .device: DeviceView()
                case .auth: AuthorizationView()
                case .stats: StatsView()
                case .permissions: PermissionsView()
                case .mcp: McpView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        store.reload()
                        stats.refresh()
                        permissions.refresh()
                    } label: {
                        Label("刷新", systemImage: "arrow.clockwise")
                    }
                }
            }
        }
    }
}

// MARK: - Shared Helpers

struct FieldRow: View {
    let label: String
    let value: String
    var mono = true
    var copyable = false
    @State private var copied = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(label)
                .foregroundStyle(.secondary)
                .frame(width: 72, alignment: .leading)
            Text(value)
                .font(mono ? .system(.body, design: .monospaced) : .body)
                .textSelection(.enabled)
            Spacer(minLength: 0)
            if copyable {
                Button(copied ? "已复制" : "复制") {
                    copyToPasteboard(value)
                    copied = true
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                }
                .controlSize(.small)
            }
        }
    }
}

private func copyToPasteboard(_ text: String) {
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
}

// MARK: - Device Page

struct DeviceView: View {
    @EnvironmentObject private var supervisor: DeviceSupervisor
    @EnvironmentObject private var store: ConfigStore
    @EnvironmentObject private var login: LoginItem

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                GroupBox("本机设备（桌面客户端托管）") {
                    VStack(alignment: .leading, spacing: 8) {
                        FieldRow(
                            label: "地址",
                            value: store.device?.address ?? "正在初始化密钥…",
                            copyable: store.device?.address != nil
                        )
                        FieldRow(label: "中继", value: store.device?.endpoints.joined(separator: "  ") ?? "-")
                        FieldRow(label: "内核", value: supervisor.binaryPath)
                        FieldRow(
                            label: "状态",
                            value: supervisor.statusLine + (supervisor.lastExit.map { "（上次 \($0)）" } ?? ""),
                            mono: false
                        )

                        Divider()

                        HStack {
                            Button(supervisor.isRunning ? "重启设备" : "启动设备") { supervisor.restart() }
                                .buttonStyle(.borderedProminent)
                            Button("停止") { supervisor.stop() }
                                .disabled(!supervisor.isRunning)
                            Button("移除 CLI 服务") { store.removeSystemService() }
                                .help("移除 launchd 后台服务并保留钥匙与 trust，让桌面 App 独占托管")
                            Spacer()
                            if supervisor.needsHandover {
                                Button("从系统服务接手") {
                                    store.removeSystemService()
                                    supervisor.clearHandover()
                                    DispatchQueue.main.asyncAfter(deadline: .now() + 1) { supervisor.restart() }
                                }
                                .buttonStyle(.borderedProminent)
                            }
                        }

                        if store.device?.trust.isEmpty ?? true {
                            Label("尚未信任任何调用方：外部调用一律会被拒绝", systemImage: "exclamationmark.triangle.fill")
                                .font(.footnote)
                                .foregroundStyle(.orange)
                        }

                        Divider()

                        HStack {
                            Toggle("登录时自动启动", isOn: Binding(get: { login.isEnabled }, set: { login.set($0) }))
                                .toggleStyle(.switch)
                            Text(login.detail).font(.footnote).foregroundStyle(.secondary)
                            Spacer()
                            if login.status == .requiresApproval {
                                Button("打开登录项设置") { login.openSettings() }
                            }
                        }

                        if let note = login.message ?? store.message {
                            Text(note).font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                    .padding(6)
                }

                GroupBox("设备实时日志") {
                    ScrollView {
                        Text(supervisor.lines.isEmpty ? "（尚无输出）" : supervisor.lines.suffix(200).joined(separator: "\n"))
                            .font(.system(.caption, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(height: 240)
                    .padding(4)
                }
            }
            .padding(16)
        }
    }
}

// MARK: - Authorization & Records Page

struct AuthorizationView: View {
    @EnvironmentObject private var store: ConfigStore
    @EnvironmentObject private var stats: StatsStore
    @State private var draft = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                GroupBox("授权管理（允许谁在这台设备执行）") {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("信任列表只由本机磁盘决定，新增或撤销 2 秒内热生效，无需重启设备。")
                            .font(.footnote)
                            .foregroundStyle(.secondary)

                        let trusted = store.device?.trust ?? []
                        if trusted.isEmpty {
                            Text("（尚未授权任何调用方）").foregroundStyle(.secondary)
                        } else {
                            ForEach(trusted, id: \.self) { address in
                                let callerStat = stats.stat(for: address)
                                HStack(alignment: .center) {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(address)
                                            .font(.system(.body, design: .monospaced))
                                            .textSelection(.enabled)
                                        if let callerStat {
                                            Text("累计 \(callerStat.total) 次调用（成功 \(callerStat.ok) · 失败 \(callerStat.failed)）· 最近 \(StatsStore.formatTime(callerStat.lastSeen))")
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                        } else {
                                            Text("尚无调用记录")
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    Spacer()
                                    Button("撤销", role: .destructive) {
                                        store.revoke(address)
                                    }
                                }
                                Divider()
                            }
                        }

                        HStack {
                            TextField("输入调用方地址（Base58）", text: $draft)
                                .font(.system(.body, design: .monospaced))
                            Button("允许") {
                                let address = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                                guard Base58.isAddress(address) else {
                                    store.message = "不是有效的 eXe 地址"
                                    return
                                }
                                store.allow(address)
                                draft = ""
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        }

                        if let message = store.message {
                            Text(message).font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                    .padding(6)
                }

                GroupBox("授权变更记录") {
                    VStack(alignment: .leading, spacing: 8) {
                        if stats.report.authEvents.isEmpty {
                            Text("（暂无授权或撤销记录）")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        } else {
                            ForEach(stats.report.authEvents) { record in
                                HStack(spacing: 10) {
                                    Text(record.action == "grant" ? "授权" : "撤销")
                                        .font(.caption.weight(.semibold))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(
                                            Capsule().fill(
                                                record.action == "grant" ? Color.green.opacity(0.18) : Color.red.opacity(0.18)
                                            )
                                        )
                                        .foregroundStyle(record.action == "grant" ? .green : .red)
                                    Text(record.address)
                                        .font(.system(.caption, design: .monospaced))
                                        .textSelection(.enabled)
                                    Spacer()
                                    Text(record.source)
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                    Text(StatsStore.formatTime(record.ts))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Divider()
                            }
                        }
                    }
                    .padding(6)
                }
            }
            .padding(16)
        }
        .task { stats.refresh() }
    }
}

// MARK: - Call Statistics Page

struct StatsView: View {
    @EnvironmentObject private var stats: StatsStore

    private var totals: AuditTotals { stats.report.totals }

    private let columns = [
        GridItem(.flexible()),
        GridItem(.flexible()),
        GridItem(.flexible()),
    ]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                LazyVGrid(columns: columns, spacing: 10) {
                    MetricBox(title: "累计调用", value: "\(totals.all)", subtitle: "近 7 天 \(totals.last7d)")
                    MetricBox(title: "成功执行", value: "\(totals.ok)", subtitle: "近 24 小时 \(totals.last24h)", color: .green)
                    MetricBox(title: "失败 / 取消", value: "\(totals.failed + totals.cancelled)", subtitle: "失败 \(totals.failed) · 取消 \(totals.cancelled)", color: totals.failed > 0 ? .red : .primary)
                    MetricBox(title: "验签拒绝", value: "\(totals.rejected)", subtitle: "未授权或非法签名", color: totals.rejected > 0 ? .orange : .primary)
                    MetricBox(title: "平均耗时", value: "\(totals.avgDurationMs) ms", subtitle: "不含被拒绝调用")
                    MetricBox(title: "活跃调用方", value: "\(stats.report.byCaller.count)", subtitle: "出现过的调用方地址")
                }

                HStack(alignment: .top, spacing: 12) {
                    GroupBox("按工具统计") {
                        VStack(alignment: .leading, spacing: 6) {
                            if stats.report.byTool.isEmpty {
                                Text("（暂无数据）").font(.footnote).foregroundStyle(.secondary)
                            } else {
                                ForEach(stats.report.byTool) { item in
                                    HStack {
                                        Text(item.tool).font(.system(.callout, design: .monospaced))
                                        Spacer()
                                        Text("总 \(item.total) · 成功 \(item.ok) · 失败 \(item.failed) · 均 \(item.avgDurationMs)ms")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Divider()
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(6)
                    }

                    GroupBox("按调用方统计") {
                        VStack(alignment: .leading, spacing: 6) {
                            if stats.report.byCaller.isEmpty {
                                Text("（暂无数据）").font(.footnote).foregroundStyle(.secondary)
                            } else {
                                ForEach(stats.report.byCaller) { item in
                                    HStack {
                                        Text(Base58.short(item.caller))
                                            .font(.system(.callout, design: .monospaced))
                                            .help(item.caller)
                                        Spacer()
                                        Text("总 \(item.total) · 成功 \(item.ok) · 拒 \(item.rejected)")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Divider()
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(6)
                    }
                }

                GroupBox("最近调用记录") {
                    VStack(alignment: .leading, spacing: 6) {
                        if stats.report.recentCalls.isEmpty {
                            Text("（还没有调用记录）")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        } else {
                            ForEach(stats.report.recentCalls) { call in
                                HStack(spacing: 10) {
                                    OutcomeBadge(outcome: call.outcome)
                                    Text(call.tool.isEmpty ? "—" : call.tool)
                                        .font(.system(.caption, design: .monospaced))
                                        .frame(width: 90, alignment: .leading)
                                    Text(Base58.short(call.caller))
                                        .font(.system(.caption, design: .monospaced))
                                        .help(call.caller)
                                    if let extra = call.code ?? call.detail {
                                        Text(extra)
                                            .font(.caption2)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    }
                                    Spacer()
                                    Text("\(call.durationMs) ms")
                                        .font(.system(.caption, design: .monospaced))
                                        .foregroundStyle(.secondary)
                                    Text(StatsStore.formatTime(call.ts))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                Divider()
                            }
                        }
                    }
                    .padding(6)
                }
            }
            .padding(16)
        }
        .task { stats.refresh() }
    }
}

private struct MetricBox: View {
    let title: String
    let value: String
    let subtitle: String
    var color: Color = .primary

    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.caption).foregroundStyle(.secondary)
                Text(value)
                    .font(.system(.title2, design: .rounded).weight(.semibold))
                    .foregroundStyle(color)
                Text(subtitle).font(.caption2).foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(4)
        }
    }
}

private struct OutcomeBadge: View {
    let outcome: String

    var body: some View {
        Text(label)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Capsule().fill(color.opacity(0.18)))
            .foregroundStyle(color)
            .frame(width: 52)
    }

    private var label: String {
        switch outcome {
        case "ok": return "成功"
        case "failed": return "失败"
        case "cancelled": return "取消"
        case "rejected": return "拒绝"
        default: return outcome
        }
    }

    private var color: Color {
        switch outcome {
        case "ok": return .green
        case "failed": return .red
        case "cancelled": return .secondary
        case "rejected": return .orange
        default: return .secondary
        }
    }
}

// MARK: - Permissions Page

struct PermissionsView: View {
    @EnvironmentObject private var supervisor: DeviceSupervisor
    @EnvironmentObject private var permissions: PermissionsModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                GroupBox("macOS 系统权限检测与授权唤起") {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("eXe.app 托管着设备进程，这里报告的是运行命令的真实权限。缺失权限时点击「请求授权」可直接唤起 macOS 原生授权提示或对应隐私设置页。")
                            .font(.footnote)
                            .foregroundStyle(.secondary)

                        ForEach(Permission.allCases) { permission in
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: symbol(for: permission))
                                    .foregroundStyle(color(for: permission))
                                    .frame(width: 20)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(permission.title).font(.body.weight(.medium))
                                    Text(permission.detail).font(.caption).foregroundStyle(.secondary)
                                    if let note = permissions.notes[permission] {
                                        Text(note).font(.caption).foregroundStyle(.secondary)
                                    }
                                }
                                Spacer()
                                if permissions.states[permission] != true {
                                    Button("请求授权") {
                                        permissions.request(permission)
                                    }
                                    .buttonStyle(.borderedProminent)
                                    .controlSize(.small)
                                }
                                Button("系统设置") {
                                    permissions.openSettings(permission)
                                }
                                .controlSize(.small)
                                Button("试一下") {
                                    permissions.prove(permission)
                                }
                                .controlSize(.small)
                            }
                            .padding(.vertical, 4)
                            Divider()
                        }

                        HStack {
                            Button("全部重新检测") { permissions.refresh() }
                            Button("重启设备进程") { supervisor.restart() }
                            Spacer()
                            Text("授权绑定到 Bundle ID (io.ntnl.exe)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(6)
                }

                GroupBox("浏览器与桌面辅助 CLI") {
                    VStack(alignment: .leading, spacing: 8) {
                        CompanionRow(
                            name: "agent-browser",
                            path: permissions.agentBrowserPath,
                            install: "brew install agent-browser"
                        )
                        Divider()
                        CompanionRow(
                            name: "agent-desktop",
                            path: permissions.agentDesktopPath,
                            install: "brew install agent-desktop"
                        )
                    }
                    .padding(6)
                }
            }
            .padding(16)
        }
        .task { permissions.refresh() }
    }

    private func symbol(for permission: Permission) -> String {
        switch permissions.states[permission] ?? nil {
        case .some(true): return "checkmark.circle.fill"
        case .some(false): return "xmark.circle.fill"
        case .none: return "questionmark.circle"
        }
    }

    private func color(for permission: Permission) -> Color {
        switch permissions.states[permission] ?? nil {
        case .some(true): return .green
        case .some(false): return .orange
        case .none: return .secondary
        }
    }
}

private struct CompanionRow: View {
    let name: String
    let path: String?
    let install: String
    @State private var copied = false

    var body: some View {
        HStack {
            Image(systemName: path != nil ? "checkmark.circle.fill" : "circle.dashed")
                .foregroundStyle(path != nil ? .green : .secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.system(.body, design: .monospaced))
                Text(path ?? "未安装（\(install)）")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            if path == nil {
                Button(copied ? "已复制命令" : "复制安装命令") {
                    copyToPasteboard(install)
                    copied = true
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                }
                .controlSize(.small)
            }
        }
    }
}

// MARK: - MCP Page

struct McpView: View {
    @EnvironmentObject private var store: ConfigStore
    @State private var label = ""
    @State private var address = ""
    @State private var copied = false

    private var snippet: String {
        let prefix = store.caller?.toolPrefix ?? "exe"
        let binary = Paths.binary?.path ?? "exe"
        return """
        {
          "mcpServers": {
            "\(prefix)": {
              "type": "stdio",
              "command": "\(binary)",
              "args": ["mcp"]
            }
          }
        }
        """
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                GroupBox("本机调用方（MCP）") {
                    VStack(alignment: .leading, spacing: 8) {
                        FieldRow(
                            label: "调用方",
                            value: store.caller?.address ?? "尚未初始化调用方钥匙",
                            copyable: store.caller?.address != nil
                        )
                        FieldRow(label: "工具前缀", value: store.caller?.toolPrefix ?? "exe")
                        if store.caller == nil {
                            Button("初始化调用方钥匙") { store.initCaller() }
                                .buttonStyle(.borderedProminent)
                        }
                        Text("把本机调用方地址加到目标设备的 trust 里，Agent 即可通过 exe_devices / exe_bash / exe_image 操作它们。")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    .padding(6)
                }

                GroupBox("设备表") {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(store.caller?.devices.keys.sorted() ?? [], id: \.self) { key in
                            HStack {
                                Text(key).frame(width: 120, alignment: .leading)
                                Text(store.caller?.devices[key] ?? "")
                                    .font(.system(.caption, design: .monospaced))
                                    .textSelection(.enabled)
                                Spacer()
                                Button("删除", role: .destructive) {
                                    var devices = store.caller?.devices ?? [:]
                                    devices.removeValue(forKey: key)
                                    store.setDevices(devices)
                                }
                            }
                            Divider()
                        }
                        HStack {
                            TextField("名字", text: $label).frame(width: 120)
                            TextField("设备地址", text: $address).font(.system(.body, design: .monospaced))
                            Button("添加") {
                                let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
                                guard !label.isEmpty, Base58.isAddress(trimmed) else {
                                    store.message = "名字不能为空，地址必须是 Base58"
                                    return
                                }
                                var devices = store.caller?.devices ?? [:]
                                devices[label] = trimmed
                                store.setDevices(devices)
                                label = ""
                                address = ""
                            }
                            .disabled(store.caller == nil)
                        }
                    }
                    .padding(6)
                }

                GroupBox("Harness 配置片段") {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(snippet)
                            .font(.system(.caption, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        HStack {
                            Button(copied ? "已复制" : "复制配置") {
                                copyToPasteboard(snippet)
                                copied = true
                                DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                            }
                            Button("刷新") { store.reload(); copied = false }
                        }
                    }
                    .padding(6)
                }
            }
            .padding(16)
        }
    }
}
