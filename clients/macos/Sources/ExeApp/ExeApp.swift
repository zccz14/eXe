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

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    let supervisor = DeviceSupervisor.shared
    let store = ConfigStore()
    let stats = StatsStore()
    let permissions = PermissionsModel()
    let login = LoginItem()
    let navigation = AppNavigation()
    private var bootstrapped = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        bootstrapIfNeeded()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationWillTerminate(_ notification: Notification) {
        supervisor.stop()
    }

    func bootstrapIfNeeded() {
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
}

private struct MenuBarLabel: View {
    @ObservedObject var supervisor: DeviceSupervisor
    @ObservedObject var permissions: PermissionsModel

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: supervisor.isRunning ? "antenna.radiowaves.left.and.right" : "antenna.radiowaves.left.and.right.slash")
            if permissions.missingCount > 0 {
                Image(systemName: "exclamationmark.circle.fill")
            }
        }
    }
}

@main
struct ExeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        Window("eXe 控制面板", id: "control-panel") {
            ControlPanelView()
                .environmentObject(delegate.supervisor)
                .environmentObject(delegate.store)
                .environmentObject(delegate.stats)
                .environmentObject(delegate.permissions)
                .environmentObject(delegate.login)
                .environmentObject(delegate.navigation)
                .frame(minWidth: 860, minHeight: 580)
                .task { delegate.bootstrapIfNeeded() }
        }
        .defaultSize(width: 940, height: 640)

        MenuBarExtra {
            TrayPopoverView()
                .environmentObject(delegate.supervisor)
                .environmentObject(delegate.store)
                .environmentObject(delegate.stats)
                .environmentObject(delegate.permissions)
                .environmentObject(delegate.navigation)
                .task {
                    delegate.bootstrapIfNeeded()
                    delegate.store.reload()
                    delegate.stats.refresh()
                    delegate.permissions.refresh()
                }
        } label: {
            MenuBarLabel(supervisor: delegate.supervisor, permissions: delegate.permissions)
        }
        .menuBarExtraStyle(.window)
    }
}
