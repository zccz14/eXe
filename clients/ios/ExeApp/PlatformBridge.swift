import UIKit

/// C callbacks the Rust mobile core invokes for actions requiring UIKit
/// (currently `open <url>` in the in-process POSIX shell engine).
enum PlatformBridge {
    static func register() {
        var bridge = ExePlatform(context: nil, open_url: exeOpenURLCallback)
        exe_mobile_register_platform(&bridge)
    }
}

private func exeOpenURLCallback(
    _ context: UnsafeMutableRawPointer?,
    _ url: UnsafePointer<CChar>?
) -> Int32 {
    guard let url else { return 0 }
    return PlatformBridge.open(url: String(cString: url))
}

extension PlatformBridge {
    fileprivate static func open(url: String) -> Int32 {
        guard let target = URL(string: url) else { return 0 }
        let box = ResultBox()
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.main.async {
            UIApplication.shared.open(target, options: [:]) { success in
                box.value = success ? 1 : 0
                done.signal()
            }
        }
        if done.wait(timeout: .now() + 15) == .timedOut { return 0 }
        return box.value
    }

    fileprivate final class ResultBox: @unchecked Sendable {
        var value: Int32 = 0
    }
}
