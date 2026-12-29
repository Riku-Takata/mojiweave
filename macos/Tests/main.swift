import CoreGraphics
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
let learnedFlags = (0..<10).map { $0 == 8 }
let page = CandidatePage(candidates: choices, selected: 8, clauseHeader: "文節 1/2", learned: learnedFlags)
precondition(page.rows.count == 3 && page.selectedRow == 1)
precondition(page.rows == ["候補7", "候補8", "候補9"])
precondition(page.pageNumber == 2 && page.pageCount == 2)
precondition(page.clauseHeader == "文節 1/2")
precondition(page.selectionKey(forRow: 1) == 0x32)
precondition(page.selectionKey(forRow: 3) == nil)
precondition(page.globalIndex(forRow: 1) == 8)
precondition(page.globalIndex(forRow: 3) == nil)
precondition(!page.isLearnedRow(0) && page.isLearnedRow(1) && !page.isLearnedRow(2))
let deleteRect = CandidatePage.deleteButtonRect(in: CGRect(x: 6, y: 30, width: 200, height: 26))
precondition(deleteRect.maxX <= 206 && deleteRect.minX > 170 && deleteRect.width == CandidatePage.deleteButtonSize)
precondition(CandidatePage(candidates: choices, selected: 10).rows.isEmpty)

let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
let panelSize = CGSize(width: 220, height: 180)
// Default: placed above the caret
let above = CandidatePage.panelOrigin(
    for: panelSize,
    near: CGRect(x: 300, y: 200, width: 2, height: 20),
    fallbackPoint: CGPoint(x: 500, y: 500),
    in: screen
)
precondition(above == CGPoint(x: 300, y: 226))
// Near top of screen: flips below the caret
let below = CandidatePage.panelOrigin(
    for: panelSize,
    near: CGRect(x: 300, y: 800, width: 2, height: 20),
    fallbackPoint: CGPoint(x: 500, y: 500),
    in: screen
)
precondition(below == CGPoint(x: 300, y: 614))
// Invalid (0, 0, 0, 18) caret rect must NOT pin to bottom-left; falls back above cursor
precondition(!CandidatePage.isValidCaretRect(CGRect(x: 0, y: 0, width: 0, height: 18)))
let fallback = CandidatePage.panelOrigin(
    for: panelSize,
    near: CGRect(x: 0, y: 0, width: 0, height: 18),
    fallbackPoint: CGPoint(x: 600, y: 400),
    in: screen
)
precondition(fallback == CGPoint(x: 600, y: 424))

for ch in "hennkannya" {
    _ = key(Int(ch.uppercased().utf8.first!), String(ch))
}
let text = key(13)["Commit"] as? [String: Any]
precondition(text?["text"] as? String == "へんかんや")
