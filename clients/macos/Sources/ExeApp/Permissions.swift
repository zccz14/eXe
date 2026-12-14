import AppKit
import ApplicationServices
import Combine
import CoreGraphics
import Foundation

enum Permission: String, CaseIterable, Identifiable {
    case screen, accessibility, inputMonitoring, automation, fullDisk

    var id: String { rawValue }

    var title: String {
        switch self {
        case .screen: return "屏幕录制"
        case .accessibility: return "辅助功能"
        case .inputMonitoring: return "输入监控"
        case .automation: return "自动化（控制其他 App）"
        case .fullDisk: return "完全磁盘访问"
        }
    }

    var detail: String {
        switch self {
        case .screen: return "截图、录屏、看窗口内容"
        case .accessibility: return "模拟点击、按键、读界面元素"
        case .inputMonitoring: return "监听键盘和鼠标事件"
        case .automation: return "让别的 App 干活，例如 System Events"
        case .fullDisk: return "读被保护的数据（邮件、信息、Safari 等）"
        }
    }

    var settings: URL? {
        let anchor: String
        switch self {
        case .screen: anchor = "Privacy_ScreenCapture"
        case .accessibility: anchor = "Privacy_Accessibility"
        case .inputMonitoring: anchor = "Privacy_ListenEvent"
        case .automation: anchor = "Privacy_Automation"
        case .fullDisk: anchor = "Privacy_AllFiles"
        }
        return URL(string: "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?\(anchor)")
    }
}

@MainActor
final class PermissionsModel: ObservableObject {
    @Published private(set) var states: [Permission: Bool?] = [:]
    @Published private(set) var notes: [Permission: String] = [:]
    @Published private(set) var agentBrowserPath: String?
    @Published private(set) var agentDesktopPath: String?

    var missingCount: Int {
        Permission.allCases.filter { states[$0] == false }.count
    }

    var grantedCount: Int {
        Permission.allCases.filter { states[$0] == true }.count
    }

    func refresh() {
        for permission in Permission.allCases {
            states[permission] = check(permission)
        }
        agentBrowserPath = Paths.companionBinary("agent-browser")
        agentDesktopPath = Paths.companionBinary("agent-desktop")
    }

    func request(_ permission: Permission) {
        switch permission {
        case .screen:
            let granted = CGRequestScreenCaptureAccess()
            states[permission] = granted
            if granted {
                notes[permission] = "已获得屏幕录制权限"
            } else {
                openSettings(permission)
                notes[permission] = "已唤起屏幕录制授权并打开系统设置；允许后可能需要重启 eXe"
            }
        case .accessibility:
            let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
            let granted = AXIsProcessTrustedWithOptions(options)
            states[permission] = granted
            if granted {
                notes[permission] = "已获得辅助功能权限"
            } else {
                notes[permission] = "已弹出系统辅助功能授权引导；若未弹窗请点击「系统设置」"
            }
        case .inputMonitoring:
            let granted = CGRequestListenEventAccess()
            states[permission] = granted
            if granted {
                notes[permission] = "已获得输入监控权限"
            } else {
                openSettings(permission)
                notes[permission] = "已唤起输入监控授权并打开系统设置"
            }
        case .automation:
            let script = NSAppleScript(source: "tell application \"System Events\" to return name")
            var error: NSDictionary?
            script?.executeAndReturnError(&error)
            if error == nil {
                states[permission] = true
                notes[permission] = "已获得自动化权限"
            } else if (error?[NSAppleScript.errorNumber] as? Int) == -1743 {
                states[permission] = false
                openSettings(permission)
                notes[permission] = "系统此前拒绝了自动化请求，已打开系统设置以便开启"
            } else {
                states[permission] = nil
                openSettings(permission)
                notes[permission] = "已触发自动化检查并打开系统设置"
            }
        case .fullDisk:
            openSettings(permission)
            notes[permission] = "完全磁盘访问须在系统设置中手动勾选 eXe，已为您打开设置页"
        }
    }

    func openSettings(_ permission: Permission) {
        if let url = permission.settings {
            NSWorkspace.shared.open(url)
        }
    }

    func prove(_ permission: Permission) {
        switch permission {
        case .screen:
            let path = NSTemporaryDirectory() + "exe-probe.png"
            try? FileManager.default.removeItem(atPath: path)
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            process.arguments = ["-x", path]
            try? process.run()
            process.waitUntilExit()
            let attributes = try? FileManager.default.attributesOfItem(atPath: path)
            let size = (attributes?[.size] as? Int) ?? 0
            let ok = process.terminationStatus == 0 && size > 0
            states[permission] = ok
            notes[permission] = ok ? "实测通过：截到 \(size) 字节截图" : "实测失败（退出码 \(process.terminationStatus)）：授权尚未生效"
        case .accessibility:
            let system = AXUIElementCreateSystemWide()
            var focused: CFTypeRef?
            let status = AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focused)
            let ok = status == .success
            states[permission] = ok
            notes[permission] = ok ? "实测通过：已读取前台焦点元素" : "实测失败（AXError \(status.rawValue)）：授权尚未生效"
        default:
            let value = check(permission)
            states[permission] = value
            notes[permission] = value == true ? "系统报告已授权" : "系统报告未授权"
        }
    }

    private func check(_ permission: Permission) -> Bool? {
        switch permission {
        case .screen:
            return CGPreflightScreenCaptureAccess()
        case .accessibility:
            return AXIsProcessTrusted()
        case .inputMonitoring:
            return CGPreflightListenEventAccess()
        case .automation:
            let script = NSAppleScript(source: "tell application \"System Events\" to return name")
            var error: NSDictionary?
            script?.executeAndReturnError(&error)
            guard let error else { return true }
            return (error[NSAppleScript.errorNumber] as? Int) == -1743 ? false : nil
        case .fullDisk:
            let probe = NSHomeDirectory() + "/Library/Application Support/com.apple.TCC/TCC.db"
            guard FileManager.default.fileExists(atPath: probe) else { return nil }
            do {
                _ = try FileHandle(forReadingFrom: URL(fileURLWithPath: probe))
                return true
            } catch {
                return false
            }
        }
    }
}
