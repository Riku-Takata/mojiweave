import Cocoa
import InputMethodKit

enum AiImeAppState {
    static var server: IMKServer?
    static var sharedCandidates: IMKCandidates?
}

let connectionName = Bundle.main.infoDictionary?["InputMethodConnectionName"] as? String
    ?? "AiIme_1_Connection"
let bundleIdentifier = Bundle.main.bundleIdentifier ?? "com.aiime.inputmethod.AiIme"

AiImeAppState.server = IMKServer(name: connectionName, bundleIdentifier: bundleIdentifier)
if let server = AiImeAppState.server {
    AiImeAppState.sharedCandidates = IMKCandidates(
        server: server,
        panelType: kIMKSingleColumnScrollingCandidatePanel
    )
}

NSApplication.shared.run()
