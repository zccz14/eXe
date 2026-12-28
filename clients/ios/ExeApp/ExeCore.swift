import Foundation
import UIKit

/// Thin Swift wrapper around `exe_mobile_*` (`clients/crates/exe-mobile`).
/// Private keys and trust config live in `Application Support/eXe`, while the
/// `shell` / `view_image` workspace lives in `Documents/eXe` (visible in Files).
struct ExeCore {
    let configDirectory: URL
    let workDirectory: URL

    init(fileManager: FileManager = .default) {
        configDirectory = fileManager
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("eXe", isDirectory: true)
        workDirectory = fileManager
            .urls(for: .documentDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("eXe", isDirectory: true)
        try? fileManager.createDirectory(at: configDirectory, withIntermediateDirectories: true)
        try? fileManager.createDirectory(at: workDirectory, withIntermediateDirectories: true)
    }

    var appVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    }

    func start() -> Bool {
        let info: [String: String] = [
            "hostname": UIDevice.current.name,
            "platform": "ios \(UIDevice.current.systemVersion) (arm64)",
            "version": appVersion,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: info),
              let json = String(data: data, encoding: .utf8) else {
            return false
        }
        return exe_mobile_start(configDirectory.path, workDirectory.path, json)
    }

    func stop() {
        exe_mobile_stop()
    }

    func status() -> [String: Any]? {
        decodeJSON(exe_mobile_status(configDirectory.path))
    }

    func trustAdd(_ address: String) -> [String: Any]? {
        decodeJSON(exe_mobile_trust_add(configDirectory.path, address))
    }

    func trustRemove(_ address: String) -> [String: Any]? {
        decodeJSON(exe_mobile_trust_remove(configDirectory.path, address))
    }

    func stats(recentLimit: UInt32 = 30) -> [String: Any]? {
        decodeJSON(exe_mobile_stats(configDirectory.path, recentLimit))
    }

    func reset() -> [String: Any]? {
        decodeJSON(exe_mobile_reset(configDirectory.path))
    }

    private func decodeJSON(_ pointer: UnsafeMutablePointer<CChar>?) -> [String: Any]? {
        guard let pointer else { return nil }
        defer { exe_mobile_string_free(pointer) }
        let text = String(cString: pointer)
        guard let data = text.data(using: .utf8) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }
}
