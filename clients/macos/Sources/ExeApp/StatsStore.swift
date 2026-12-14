import Combine
import Foundation

struct AuditTotals: Decodable, Sendable {
    let all: UInt64
    let ok: UInt64
    let failed: UInt64
    let cancelled: UInt64
    let rejected: UInt64
    let last24h: UInt64
    let last7d: UInt64
    let avgDurationMs: UInt64

    enum CodingKeys: String, CodingKey {
        case all, ok, failed, cancelled, rejected
        case last24h = "last_24h"
        case last7d = "last_7d"
        case avgDurationMs = "avg_duration_ms"
    }

    static let empty = AuditTotals(
        all: 0, ok: 0, failed: 0, cancelled: 0, rejected: 0,
        last24h: 0, last7d: 0, avgDurationMs: 0
    )
}

struct ToolStat: Decodable, Identifiable, Sendable {
    let tool: String
    let total: UInt64
    let ok: UInt64
    let failed: UInt64
    let cancelled: UInt64
    let avgDurationMs: UInt64

    var id: String { tool }

    enum CodingKeys: String, CodingKey {
        case tool, total, ok, failed, cancelled
        case avgDurationMs = "avg_duration_ms"
    }
}

struct CallerStat: Decodable, Identifiable, Sendable {
    let caller: String
    let total: UInt64
    let ok: UInt64
    let failed: UInt64
    let cancelled: UInt64
    let rejected: UInt64
    let lastSeen: UInt64

    var id: String { caller }

    enum CodingKeys: String, CodingKey {
        case caller, total, ok, failed, cancelled, rejected
        case lastSeen = "last_seen"
    }
}

struct CallRecord: Decodable, Identifiable, Sendable {
    let ts: UInt64
    let callId: String
    let caller: String
    let tool: String
    let outcome: String
    let durationMs: UInt64
    let code: String?
    let detail: String?

    var id: String { "\(ts)-\(callId)" }

    enum CodingKeys: String, CodingKey {
        case ts, caller, tool, outcome, code, detail
        case callId = "call_id"
        case durationMs = "duration_ms"
    }
}

struct AuthRecord: Decodable, Identifiable, Sendable {
    let ts: UInt64
    let action: String
    let address: String
    let source: String

    var id: String { "\(ts)-\(action)-\(address)" }
}

struct StatsReport: Decodable, Sendable {
    let generatedAt: UInt64
    let totals: AuditTotals
    let byTool: [ToolStat]
    let byCaller: [CallerStat]
    let recentCalls: [CallRecord]
    let authEvents: [AuthRecord]

    enum CodingKeys: String, CodingKey {
        case totals
        case generatedAt = "generated_at"
        case byTool = "by_tool"
        case byCaller = "by_caller"
        case recentCalls = "recent_calls"
        case authEvents = "auth_events"
    }

    static let empty = StatsReport(
        generatedAt: 0, totals: .empty, byTool: [], byCaller: [], recentCalls: [], authEvents: []
    )
}

@MainActor
final class StatsStore: ObservableObject {
    @Published private(set) var report: StatsReport = .empty
    @Published private(set) var lastError: String?

    private var timer: Timer?

    func startPolling() {
        refresh()
        guard timer == nil else { return }
        timer = Timer.scheduledTimer(withTimeInterval: 10, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refresh()
            }
        }
    }

    func refresh() {
        guard let binary = Paths.binary else { return }
        Task {
            let outcome = await Task.detached(priority: .utility) {
                Self.fetch(binary: binary)
            }.value
            switch outcome {
            case .success(let decoded):
                self.report = decoded
                self.lastError = nil
            case .failure(let error):
                self.lastError = error.localizedDescription
            }
        }
    }

    private nonisolated static func fetch(binary: URL) -> Result<StatsReport, Error> {
        let process = Process()
        process.executableURL = binary
        process.arguments = ["stats", "--json"]
        let out = Pipe()
        let err = Pipe()
        process.standardOutput = out
        process.standardError = err
        do {
            try process.run()
            let data = out.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            guard process.terminationStatus == 0 else {
                let message = String(data: err.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? "exe stats failed"
                return .failure(NSError(domain: "io.ntnl.exe", code: Int(process.terminationStatus), userInfo: [
                    NSLocalizedDescriptionKey: message.trimmingCharacters(in: .whitespacesAndNewlines),
                ]))
            }
            return .success(try JSONDecoder().decode(StatsReport.self, from: data))
        } catch {
            return .failure(error)
        }
    }

    func stat(for caller: String) -> CallerStat? {
        report.byCaller.first { $0.caller == caller }
    }

    static func formatTime(_ ts: UInt64) -> String {
        guard ts > 0 else { return "-" }
        let date = Date(timeIntervalSince1970: TimeInterval(ts))
        let formatter = DateFormatter()
        formatter.dateStyle = .short
        formatter.timeStyle = .medium
        return formatter.string(from: date)
    }
}
