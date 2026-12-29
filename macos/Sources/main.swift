import Cocoa
import InputMethodKit

enum AiImeAppState {
    static var server: IMKServer?
    static var sharedCandidates: IMKCandidates?
}

let application = NSApplication.shared
let bundleIdentifier = Bundle.main.bundleIdentifier ?? "com.aiime.inputmethod.AiIme"
let connectionName = Bundle.main.infoDictionary?["InputMethodConnectionName"] as? String
    ?? "\(bundleIdentifier)_Connection"

AiImeAppState.server = IMKServer(name: connectionName, bundleIdentifier: bundleIdentifier)
if let server = AiImeAppState.server {
    AiImeAppState.sharedCandidates = IMKCandidates(
        server: server,
        panelType: kIMKSingleColumnScrollingCandidatePanel
    )
    AiImeAppState.sharedCandidates?.setSelectionKeys(CandidatePage.keyCodes)
}

application.run()
