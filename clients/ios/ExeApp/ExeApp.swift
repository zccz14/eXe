import SwiftUI

@main
struct ExeApp: App {
    init() {
        PlatformBridge.register()
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}
