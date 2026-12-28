import Combine
import Foundation
import UIKit

struct CallActivityRow: Identifiable {
    let id: String
    let line: String
}

/// View model for the single-screen eXe iOS app.
@MainActor
final class ExeModel: ObservableObject {
    @Published var enabled: Bool
    @Published private(set) var phaseName = "stopped"
    @Published private(set) var statusText = ""
    @Published private(set) var address = ""
    @Published private(set) var trust: [String] = []
    @Published private(set) var callerStats: [String: String] = [:]
    @Published private(set) var statsSummary = ""
    @Published private(set) var recentActivity: [CallActivityRow] = []
    @Published private(set) var canRetry = false
    @Published private(set) var canReset = false
    @Published private(set) var keepAliveActive = false
    @Published var callerInput = ""
    @Published var feedback: String?

    private let core: ExeCore
    private let keepAlive = KeepAlive()
    private var timer: Timer?

    private static let enabledKey = "exeEnabled"

    init(core: ExeCore = ExeCore()) {
        self.core = core
        enabled = UserDefaults.standard.bool(forKey: Self.enabledKey)
    }

    var version: String { core.appVersion }

    func begin() {
        if enabled {
            startDevice()
        }
        render()
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.tick() }
        }
    }

    func end() {
        timer?.invalidate()
        timer = nil
    }

    func setEnabled(_ value: Bool) {
        enabled = value
        UserDefaults.standard.set(value, forKey: Self.enabledKey)
        if value {
            startDevice()
        } else {
            core.stop()
            keepAlive.stop()
        }
        render()
    }

    func retry() {
        enabled = true
        UserDefaults.standard.set(true, forKey: Self.enabledKey)
        startDevice()
        render()
    }

    func copyAddress() {
        guard !address.isEmpty else { return }
        UIPasteboard.general.string = address
        feedback = String(localized: "copied_address")
    }

    func pasteCaller() {
        if let text = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines),
           !text.isEmpty {
            callerInput = text
        }
    }

    func addCaller() {
        let candidate = callerInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !candidate.isEmpty else { return }
        guard let res = core.trustAdd(candidate) else {
            feedback = String(localized: "error_native")
            return
        }
        if res["ok"] as? Bool == true {
            callerInput = ""
            feedback = String(localized: "trust_added")
        } else {
            feedback = res["error"] as? String ?? String(localized: "error_invalid_address")
        }
        render()
    }

    func removeCaller(_ caller: String) {
        guard let res = core.trustRemove(caller) else { return }
        if res["ok"] as? Bool == true {
            feedback = String(localized: "trust_removed")
        } else {
            feedback = res["error"] as? String
        }
        render()
    }

    func resetIdentity() {
        guard canReset, let res = core.reset() else { return }
        if res["ok"] as? Bool == true {
            feedback = String(localized: "reset_done")
        } else {
            feedback = res["error"] as? String
        }
        render()
    }

    func tick() {
        if enabled && !keepAlive.isActive {
            keepAlive.start()
        }
        render()
    }

    private func startDevice() {
        keepAlive.start()
        _ = core.start()
    }

    private func render() {
        keepAliveActive = keepAlive.isActive
        let snapshot = core.status()
        let phase = snapshot?["phase"] as? [String: Any]
        let name = phase?["name"] as? String ?? "stopped"
        phaseName = name

        switch name {
        case "starting":
            statusText = String(localized: "phase_starting")
        case "connecting":
            let ep = phase?["endpoint"] as? String ?? ""
            statusText = String(format: String(localized: "phase_connecting"), ep)
        case "online":
            let ep = phase?["endpoint"] as? String ?? ""
            statusText = String(format: String(localized: "phase_online"), ep)
        case "reconnecting":
            let attempt = phase?["attempt"] as? Int ?? 0
            let err = phase?["last_error"] as? String ?? ""
            statusText = String(format: String(localized: "phase_reconnecting"), attempt, err)
        case "failed":
            let msg = phase?["message"] as? String ?? ""
            statusText = String(format: String(localized: "phase_failed"), msg)
        default:
            statusText = String(localized: "phase_stopped")
        }

        address = snapshot?["address"] as? String ?? ""
        trust = snapshot?["trust"] as? [String] ?? []

        let running = snapshot?["running"] as? Bool ?? false
        canRetry = name == "failed"
        canReset = name == "stopped" && !running

        renderStats()
    }

    private func renderStats() {
        guard let stats = core.stats(recentLimit: 25) else { return }
        let totals = stats["totals"] as? [String: Any]
        let all = totals?["all"] as? Int ?? 0
        let last24h = totals?["last_24h"] as? Int ?? 0
        let ok = totals?["ok"] as? Int ?? 0
        let failed = (totals?["failed"] as? Int ?? 0) + (totals?["cancelled"] as? Int ?? 0)
        let rejected = totals?["rejected"] as? Int ?? 0
        let avgMs = totals?["avg_duration_ms"] as? Int ?? 0
        statsSummary = String(
            format: String(localized: "stats_summary"),
            all, last24h, ok, failed, rejected, avgMs
        )

        var map: [String: String] = [:]
        if let byCaller = stats["by_caller"] as? [[String: Any]] {
            for item in byCaller {
                guard let caller = item["caller"] as? String else { continue }
                let total = item["total"] as? Int ?? 0
                let cOk = item["ok"] as? Int ?? 0
                let cFail = item["failed"] as? Int ?? 0
                map[caller] = String(format: String(localized: "trust_caller_stats"), total, cOk, cFail)
            }
        }
        callerStats = map

        let df = DateFormatter()
        df.dateStyle = .short
        df.timeStyle = .medium
        var rows: [CallActivityRow] = []
        if let calls = stats["recent_calls"] as? [[String: Any]] {
            for (idx, c) in calls.prefix(15).enumerated() {
                let ts = c["ts"] as? Double ?? 0
                let tool = (c["tool"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "-"
                let outcome = c["outcome"] as? String ?? ""
                let dur = c["duration_ms"] as? Int ?? 0
                let caller = shortAddress(c["caller"] as? String ?? "")
                let stamp = df.string(from: Date(timeIntervalSince1970: ts))
                rows.append(CallActivityRow(
                    id: "c-\(idx)-\(c["call_id"] as? String ?? "")",
                    line: "[\(stamp)] \(tool) · \(outcome) (\(dur)ms) · \(caller)"
                ))
            }
        }
        if let auths = stats["auth_events"] as? [[String: Any]] {
            for (idx, a) in auths.prefix(10).enumerated() {
                let ts = a["ts"] as? Double ?? 0
                let action = a["action"] as? String ?? ""
                let addr = shortAddress(a["address"] as? String ?? "")
                let stamp = df.string(from: Date(timeIntervalSince1970: ts))
                rows.append(CallActivityRow(
                    id: "a-\(idx)-\(ts)",
                    line: "[\(stamp)] trust:\(action) · \(addr)"
                ))
            }
        }
        recentActivity = rows
    }

    private func shortAddress(_ value: String) -> String {
        value.count > 12 ? "\(value.prefix(6))…\(value.suffix(4))" : value
    }
}
