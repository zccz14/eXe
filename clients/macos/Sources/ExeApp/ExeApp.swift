import AppKit
import SwiftUI

enum PanelSection: String, CaseIterable, Identifiable {
    case device, auth, stats, permissions, mcp

    var id: String { rawValue }

    var title: String {
        switch self {
        case .device: return "设备"
        case .auth: return "授权与记录"
        case .stats: return "调用统计"
        case .permissions: return "系统权限"
        case .mcp: return "MCP"
        }
    }

    var icon: String {
        switch self {
        case .device: return "desktopcomputer"
        case .auth: return "person.badge.key"
        case .stats: return "chart.bar"
        case .permissions: return "lock.shield"
        case .mcp: return "point.3.connected.trianglepath.dotted"
        }
    }
}

@MainActor
final class AppNavigation: ObservableObject {
    @Published var selection: PanelSection = .device
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationWillTerminate(_ notification: Notification) {
        DeviceSupervisor.shared.stop()
    }
}

@main
struct ExeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @StateObject private var supervisor = DeviceSupervisor.shared
    @StateObject private var store = ConfigStore()
    @StateObject private var stats = StatsStore()
    @StateObject private var permissions = PermissionsModel()
    @StateObject private var login = LoginItem()
    @StateObject private var navigation = AppNavigation()
    @State private var bootstrapped = false

    private func bootstrapIfNeeded() {
        guard !bootstrapped else { return }
        bootstrapped = true
        store.onChanged = { [weak stats] in
            stats?.refresh()
        }
        supervisor.onActivity = { [weak stats, weak store] in
            Task { @MainActor in
                store?.reload()
                stats?.refresh()
            }
        }
        store.ensureInitialized()
        login.reconcile()
        permissions.refresh()
        stats.startPolling()
        supervisor.start()
    }

    var body: some Scene {
        Window("eXe 控制面板", id: "control-panel") {
            ControlPanelView()
                .environmentObject(supervisor)
                .environmentObject(store)
                .environmentObject(stats)
                .environmentObject(permissions)
                .environmentObject(login)
                .environmentObject(navigation)
                .frame(minWidth: 860, minHeight: 580)
                .task { bootstrapIfNeeded() }
        }
        .defaultSize(width: 940, height: 640)

        MenuBarExtra {
            TrayPopoverView()
                .environmentObject(supervisor)
                .environmentObject(store)
                .environmentObject(stats)
                .environmentObject(permissions)
                .environmentObject(navigation)
                .task {
                    bootstrapIfNeeded()
                    store.reload()
                    stats.refresh()
                    permissions.refresh()
                }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: supervisor.isRunning ? "antenna.radiowaves.left.and.right" : "antenna.radiowaves.left.and.right.slash")
                if permissions.missingCount > 0 {
                    Image(systemName: "exclamationmark.circle.fill")
                }
            }
        }
        .menuBarExtraStyle(.window)
    }
}
