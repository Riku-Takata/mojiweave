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

// Every disconnect below destroys the Rust session, including all live caches.
func typeKeys(_ raw: String) {
    for ch in raw { _ = key(Int(ch.uppercased().utf8.first!), String(ch)) }
}

typeKeys("kyouha,moji")
precondition(client.markedText == "きょうは、文字")
// Rust closes the connection here without notifying the client.
typeKeys("wo")
precondition(client.markedText == "きょうは、文字を")
client.disconnect()
_ = key(8)
precondition(client.markedText == "きょうは、文字")
client.disconnect()
precondition((key(13)["Commit"] as? [String: Any])?["text"] as? String == "きょうは、文字")
precondition(client.markedText.isEmpty)
client.disconnect()
precondition(key(13)["PassThrough"] != nil)

// Selected homophone and candidate list must both survive.
typeKeys("hashi")
_ = key(32)
precondition(client.markedText == "橋")
client.disconnect()
_ = key(32)
precondition(client.markedText == "箸")
client.disconnect()
precondition((key(13)["Commit"] as? [String: Any])?["text"] as? String == "箸")

// Simulate the interval before launchd binds a replacement socket.
let path = CommandLine.arguments[1]
typeKana()
client.disconnect()
try FileManager.default.moveItem(atPath: path, toPath: path + ".away")
typeKeys("nq")
_ = key(8)
precondition(client.markedText == "かn")
try FileManager.default.moveItem(atPath: path + ".away", toPath: path)
typeKeys("a")
precondition(client.markedText == "かな")
precondition(key(27)["Cancel"] != nil)
client.disconnect()
typeKana()
precondition(client.markedText == "か")
_ = key(27)

typeKeys("moji")
client.disconnect()
try FileManager.default.moveItem(atPath: path, toPath: path + ".away")
precondition((key(13)["Commit"] as? [String: Any])?["text"] as? String == "文字")
precondition(client.markedText.isEmpty)
try FileManager.default.moveItem(atPath: path + ".away", toPath: path)
typeKana()
_ = key(27)

let lockPath = path + ".lock"
let first = CompositionLock(path: lockPath)
let second = CompositionLock(path: lockPath)
precondition(first.acquire() && second.acquire())
let installer = open(lockPath, O_RDWR)
precondition(installer >= 0)
first.release()
precondition(flock(installer, LOCK_EX | LOCK_NB) != 0)
second.release()
precondition(flock(installer, LOCK_EX | LOCK_NB) == 0)
precondition(!first.acquire())
close(installer)
precondition(first.acquire())
first.release()
