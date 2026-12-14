import Combine
import Foundation

final class DeviceSupervisor: ObservableObject {
    static let shared = DeviceSupervisor()

    @Published private(set) var isRunning = false
    @Published private(set) var lines: [String] = []
    @Published private(set) var lastExit: String?
    @Published private(set) var needsHandover = false

    var onActivity: (() -> Void)?

    private var process: Process?
    private var stopping = false
    private var restarts = 0

    var statusLine: String {
        if needsHandover { return "地址被系统服务占用" }
        return isRunning ? "设备运行中" : "设备未运行"
    }

    var binaryPath: String { Paths.binary?.path ?? "未找到 exe" }

    func start() {
        guard process == nil else { return }
        guard let binary = Paths.binary else {
            append("找不到 exe：请使用完整打包的 eXe.app，或运行安装脚本")
            return
        }
        stopping = false
        let child = Process()
        child.executableURL = binary
        child.arguments = ["run"]
        var environment = ProcessInfo.processInfo.environment
        environment["RUST_LOG"] = environment["RUST_LOG"] ?? "info"
        environment["EXE_HOSTED_BY_APP"] = "1"
        child.environment = environment
        let pipe = Pipe()
        child.standardOutput = pipe
        child.standardError = pipe
        let supervisor = self
        pipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            guard !data.isEmpty, let text = String(data: data, encoding: .utf8) else { return }
            supervisor.append(text)
        }
        child.terminationHandler = { finished in
            supervisor.exited(code: finished.terminationStatus)
        }
        do {
            try child.run()
            process = child
            isRunning = true
            append("started \(binary.path) run")
        } catch {
            append("启动失败：\(error.localizedDescription)")
        }
    }

    func stop() {
        stopping = true
        process?.terminate()
    }

    func clearHandover() {
        needsHandover = false
        restarts = 0
    }

    func restart() {
        guard isRunning else {
            start()
            return
        }
        stop()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { [weak self] in
            self?.start()
        }
    }

    private func exited(code: Int32) {
        DispatchQueue.main.async { [self] in
            process = nil
            isRunning = false
            lastExit = "退出码 \(code)"
            append("exited with \(code)")
            guard !stopping, !needsHandover else { return }
            restarts += 1
            let delay = min(Double(restarts) * 2, 20)
            append("unexpected exit; restarting in \(Int(delay))s")
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                guard let self, !self.isRunning, !self.stopping else { return }
                self.start()
            }
        }
    }

    private func append(_ text: String) {
        DispatchQueue.main.async { [self] in
            let stamp = ISO8601DateFormatter().string(from: Date())
            lines.append(contentsOf: text.split(separator: "\n").map { "\(stamp) \($0)" })
            if text.contains("already owns this address") { needsHandover = true }
            if text.contains("result delivered") || text.contains("rejected a call") || text.contains("trust reloaded") {
                onActivity?()
            }
            if lines.count > 500 { lines.removeFirst(lines.count - 500) }
            AppLog.write(text)
        }
    }
}
