import Cocoa
import InputMethodKit

enum AiImeAppState {
    static var server: IMKServer?
    static var candidatePanel: CandidatePanel?
}

let application = NSApplication.shared
let bundleIdentifier = Bundle.main.bundleIdentifier ?? "com.aiime.inputmethod.AiIme"
let connectionName = Bundle.main.infoDictionary?["InputMethodConnectionName"] as? String
    ?? "\(bundleIdentifier)_Connection"

AiImeAppState.server = IMKServer(name: connectionName, bundleIdentifier: bundleIdentifier)
AiImeAppState.candidatePanel = CandidatePanel()

application.run()
