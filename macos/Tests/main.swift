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
