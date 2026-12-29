import Cocoa
import InputMethodKit

@objc(AiImeInputController)
final class AiImeInputController: IMKInputController {
    private static var nextSessionSeq: UInt64 = 1
    private let sessionId: UInt64
    private let ipc = UnixSocketClient()

    private var composing = false
    private var page = CandidatePage()
    private var updatingPanel = false

    override init!(server: IMKServer!, delegate: Any!, client inputClient: Any!) {
        let pid = UInt64(ProcessInfo.processInfo.processIdentifier)
        let seq = AiImeInputController.nextSessionSeq
        AiImeInputController.nextSessionSeq += 1
        self.sessionId = (pid << 32) | (seq & 0xFFFF_FFFF)
        super.init(server: server, delegate: delegate, client: inputClient)
    }

    override func deactivateServer(_ sender: Any!) {
        _ = ipc.send(["Reset": ["session_id": sessionId]])
        composing = false
        page = CandidatePage()
        AiImeAppState.sharedCandidates?.hide()
        super.deactivateServer(sender)
    }

    override func candidates(_ sender: Any!) -> [Any]! {
        return page.rows
    }

    override func candidateSelected(_ candidateString: NSAttributedString!) {
        guard !updatingPanel, let row = candidateString?.string,
              let key = page.selectionKey(for: row), let client = self.client() else { return }
        // Use the same path as a number key so clicks preserve other clauses and learning.
        _ = sendKey(key, ch: nil, shift: false, textClient: client)
    }

    private func updatePanel(_ update: [String: Any]) {
        let candidates = update["candidates"] as? [[String: Any]] ?? []
        let previousPage = page
        page = CandidatePage(candidates: candidates.compactMap { $0["text"] as? String },
                             selected: update["selected_index"] as? Int ?? 0)
        guard let panel = AiImeAppState.sharedCandidates else { return }

        updatingPanel = true
        defer { updatingPanel = false }

        switch page.syncAction(from: previousPage, panelVisible: panel.isVisible()) {
        case .hide:
            panel.hide()
        case .reload(let selectRow):
            panel.update()
            panel.show()
            movePanelHighlight(panel, by: selectRow)
        case .move(let fallbackDelta):
            let delta: Int
            if let currentText = panel.selectedCandidateString()?.string,
               let currentRow = page.rows.firstIndex(of: currentText) {
                delta = page.selectedRow - currentRow
            } else {
                delta = fallbackDelta
            }
            movePanelHighlight(panel, by: delta)
        }
    }

    private func movePanelHighlight(_ panel: IMKCandidates, by delta: Int) {
        if delta > 0 {
            for _ in 0..<delta {
                panel.moveDown(nil)
            }
        } else if delta < 0 {
            for _ in 0..<(-delta) {
                panel.moveUp(nil)
            }
        }
    }

    override func handle(_ event: NSEvent!, client sender: Any!) -> Bool {
        guard let event = event, event.type == .keyDown, let textClient = sender as? IMKTextInput else {
            return false
        }

        let flags = event.modifierFlags
        let cmd = flags.contains(.command)
        let alt = flags.contains(.option)
        let ctrl = flags.contains(.control)
        let shift = flags.contains(.shift)

        // Never intercept Command or Option shortcuts
        if cmd || alt {
            return false
        }

        // Ctrl+Backspace (keyCode 51) -> Undo last commit
        if ctrl && !shift && event.keyCode == 51 && !composing {
            if let resp = ipc.send(["UndoLastCommit": ["session_id": sessionId]]),
               let undo = resp["UndoCommit"] as? [String: Any],
               let restore = undo["restore_display"] as? String {
                composing = true
                textClient.setMarkedText(
                    restore,
                    selectionRange: NSRange(location: (restore as NSString).length, length: 0),
                    replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
                )
                return true
            }
            return false
        }

        if ctrl {
            return false
        }

        let (vk, ch) = mapMacKey(event: event, shift: shift)
        guard vk != 0 else { return false }

        // Pass through non-printable control keys when not composing (except Shift+Space full-width space)
        if !composing && ch == nil && !(shift && vk == 0x20) {
            return false
        }

        return sendKey(vk, ch: ch, shift: shift, textClient: textClient)
    }

    private func sendKey(_ vk: Int, ch: String?, shift: Bool, textClient: IMKTextInput) -> Bool {
        let appName = NSWorkspace.shared.frontmostApplication?.localizedName
        var leftContext = ""
        if vk == 0x20 {
            let sel = textClient.selectedRange()
            if sel.location != NSNotFound && sel.location > 0 {
                let len = min(sel.location, 60)
                let range = NSRange(location: sel.location - len, length: len)
                if let attr = textClient.attributedSubstring(from: range) {
                    leftContext = attr.string
                }
            }
        }

        let req: [String: Any] = [
            "KeyDown": [
                "session_id": sessionId,
                "vkey": vk,
                "ch": ch as Any,
                "shift": shift,
                "ctrl": false,
                "alt": false,
                "context": [
                    "left_context": leftContext,
                    "app_name": appName as Any,
                    "window_title": NSNull(),
                    "caret_rect": NSNull()
                ]
            ]
        ]

        guard let resp = ipc.send(req) else {
            return false
        }

        if let update = resp["UpdateComposition"] as? [String: Any],
           let displayText = update["display_text"] as? String {
            composing = true
            let marked = NSMutableAttributedString(string: displayText)
            if update["clause_header"] is String,
               let span = update["active_clause_utf16"] as? [Int], span.count == 2,
               span[0] >= 0, span[1] > 0, span[0] <= marked.length - span[1] {
                marked.addAttribute(.underlineStyle, value: NSUnderlineStyle.thick.rawValue,
                                    range: NSRange(location: span[0], length: span[1]))
            }
            textClient.setMarkedText(
                marked,
                selectionRange: NSRange(location: marked.length, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
            updatePanel(update)
            return true
        }

        if let commit = resp["Commit"] as? [String: Any],
           let text = commit["text"] as? String {
            composing = false
            page = CandidatePage()
            AiImeAppState.sharedCandidates?.hide()
            textClient.insertText(text, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
            return true
        }

        if let cas = resp["CommitAndStart"] as? [String: Any],
           let commitText = cas["commit_text"] as? String,
           let nextDisplay = cas["next_display_text"] as? String {
            composing = true
            page = CandidatePage()
            AiImeAppState.sharedCandidates?.hide()
            textClient.insertText(commitText, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
            textClient.setMarkedText(
                nextDisplay,
                selectionRange: NSRange(location: (nextDisplay as NSString).length, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
            return true
        }

        if resp["Cancel"] != nil {
            composing = false
            page = CandidatePage()
            AiImeAppState.sharedCandidates?.hide()
            textClient.setMarkedText(
                "",
                selectionRange: NSRange(location: 0, length: 0),
                replacementRange: NSRange(location: NSNotFound, length: NSNotFound)
            )
            return true
        }

        return false
    }

    /// Maps macOS keyCode / characters into the shared Win32 VK protocol expected by `ime-engine`.
    private func mapMacKey(event: NSEvent, shift: Bool) -> (Int, String?) {
        switch event.keyCode {
        case 36, 76: return (0x0D, nil) // Return / Enter
        case 48: return (0x09, nil)     // Tab
        case 49: return (0x20, nil)     // Space
        case 51: return (0x08, nil)     // Backspace
        case 53: return (0x1B, nil)     // Escape
        case 123: return (0x25, nil)    // Left Arrow
        case 124: return (0x27, nil)    // Right Arrow
        case 125: return (0x28, nil)    // Down Arrow
        case 126: return (0x26, nil)    // Up Arrow
        default: break
        }

        if let chars = event.characters, chars.count == 1, let scalar = chars.unicodeScalars.first {
            if scalar.value >= 0x21 && scalar.value <= 0x7E {
                let vk = Int(Character(scalar).uppercased().unicodeScalars.first?.value ?? scalar.value)
                return (vk, chars)
            }
        }
        return (0, nil)
    }
}
