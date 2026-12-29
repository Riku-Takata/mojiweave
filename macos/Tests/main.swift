import Foundation

// Run by cargo test on macOS with an isolated Rust engine and socket.
alarm(10)
let client = UnixSocketClient(socketPath: CommandLine.arguments[1])
let session: UInt64 = 0x1_0000_0001

func key(_ code: Int, _ ch: String? = nil) -> [String: Any] {
    let body: [String: Any] = [
        "session_id": session, "vkey": code, "ch": ch as Any,
        "shift": false, "ctrl": false, "alt": false,
        "context": ["left_context": "", "app_name": "MojiWeave tests"]
    ]
    guard let response = client.send(["KeyDown": body]) else {
        fatalError("Missing engine response for key \(code)")
    }
    return response
}

func typeKana() {
    let _ = key(75, "k")
    let update = key(65, "a")["UpdateComposition"] as? [String: Any]
    precondition(update?["display_text"] as? String == "か")
}

typeKana()
precondition(key(27)["Cancel"] != nil)
precondition(key(13)["PassThrough"] != nil)
typeKana()
let commit = key(13)["Commit"] as? [String: Any]
precondition(commit?["text"] as? String == "か")
precondition(client.send(["Reset": ["session_id": session]])?["Cancel"] != nil)

let choices = (0..<10).map { "候補\($0)" }
let page = CandidatePage(candidates: choices, selected: 8)
precondition(page.rows.count == 3 && page.selectedRow == 1)
precondition(page.rows == ["候補7", "候補8", "候補9"])
precondition(page.selectionKey(for: page.rows[1]) == 0x32)
precondition(page.selectionKey(for: "候補0") == nil)
precondition(CandidatePage(candidates: choices, selected: 10).rows.isEmpty)

let firstPage0 = CandidatePage(candidates: choices, selected: 0)
let firstPage2 = CandidatePage(candidates: choices, selected: 2)
precondition(firstPage0.syncAction(from: CandidatePage(), panelVisible: false) == .reload(selectRow: 0))
precondition(firstPage2.syncAction(from: firstPage0, panelVisible: true) == .move(delta: 2))
precondition(firstPage0.syncAction(from: firstPage2, panelVisible: true) == .move(delta: -2))
precondition(page.syncAction(from: firstPage2, panelVisible: true) == .reload(selectRow: 1))
precondition(CandidatePage().syncAction(from: page, panelVisible: true) == .hide)

for ch in "hennkannya" {
    _ = key(Int(ch.uppercased().utf8.first!), String(ch))
}
let text = key(13)["Commit"] as? [String: Any]
precondition(text?["text"] as? String == "へんかんや")
