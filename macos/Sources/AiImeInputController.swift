import Cocoa
import InputMethodKit

@objc(AiImeInputController)
final class AiImeInputController: IMKInputController {
    private static var nextSessionSeq: UInt64 = 1
    private let sessionId: UInt64
    private let ipc = UnixSocketClient()

    private let compositionLock = CompositionLock()
    private var composing = false
    private var localContext = ""
    private var page = CandidatePage()

    override init!(server: IMKServer!, delegate: Any!, client inputClient: Any!) {
        let pid = UInt64(ProcessInfo.processInfo.processIdentifier)
        let seq = AiImeInputController.nextSessionSeq
        AiImeInputController.nextSessionSeq += 1
        self.sessionId = (pid << 32) | (seq & 0xFFFF_FFFF)
        super.init(server: server, delegate: delegate, client: inputClient)
    }

    // Commit only if the original mark still exists. A host may already
    // have committed it or switched to another text field.
    private func finishMarkedText() {
        localContext = ""
        guard composing else { return }
        composing = false
        let text = ipc.markedText
        if let target = client(), !text.isEmpty {
            let range = target.markedRange()
            if range.location != NSNotFound, range.length == (text as NSString).length,
               target.attributedSubstring(from: range)?.string == text {
                target.insertText(text, replacementRange: range)
            }
        }
        _ = ipc.send(["Reset": ["session_id": sessionId]])
        compositionLock.release()
        page = CandidatePage()
        AiImeAppState.candidatePanel?.hide()
    }

    override func commitComposition(_ sender: Any!) {
        finishMarkedText()
    }

    override func deactivateServer(_ sender: Any!) {
        if composing { finishMarkedText() }
        else { _ = ipc.send(["Reset": ["session_id": sessionId]]) }
        compositionLock.release()
        page = CandidatePage()
        AiImeAppState.candidatePanel?.hide()
        super.deactivateServer(sender)
    }

    private func caretRect(for textClient: IMKTextInput) -> NSRect {
        let marked = textClient.markedRange()
        let sel = textClient.selectedRange()
        let candidates: [Int] = [
            marked.location != NSNotFound ? marked.location : nil,
            sel.location != NSNotFound ? sel.location : nil,
            0
        ].compactMap { $0 }

        for index in candidates {
            let rect = textClient.firstRect(
                forCharacterRange: NSRange(location: index, length: 0),
                actualRange: nil
            )
            if CandidatePage.isValidCaretRect(rect) {
                return rect
            }
        }

        for index in candidates {
            var rect = NSRect.zero
            _ = textClient.attributes(forCharacterIndex: index, lineHeightRectangle: &rect)
            if CandidatePage.isValidCaretRect(rect) {
                return rect
            }
        }

        return .zero
    }

    private func updatePanel(_ update: [String: Any], textClient: IMKTextInput) {
        let candidates = update["candidates"] as? [[String: Any]] ?? []
        let clauseHeader = update["clause_header"] as? String
        page = CandidatePage(
            candidates: candidates.compactMap { $0["text"] as? String },
            selected: update["selected_index"] as? Int ?? 0,
            clauseHeader: clauseHeader,
            learned: candidates.map { ($0["learned"] as? Bool) ?? false }
        )
        guard let panel = AiImeAppState.candidatePanel else { return }
        guard !page.rows.isEmpty else {
            panel.hide()
            return
        }
        panel.show(
            page: page,
            caretRect: caretRect(for: textClient),
            onSelectRow: { [weak self] rowIndex in
                guard let self, let key = self.page.selectionKey(forRow: rowIndex),
                      let client = self.client() else { return }
                // Use the same path as a number key so clicks preserve other clauses and learning.
                _ = self.sendKey(key, ch: nil, shift: false, textClient: client)
            },
            onDeleteRow: { [weak self] rowIndex in
                guard let self, let globalIdx = self.page.globalIndex(forRow: rowIndex),
                      let client = self.client() else { return }
                _ = self.deleteLearnedCandidate(at: globalIdx, textClient: client)
            }
        )
    }

    private func deleteLearnedCandidate(at index: Int, textClient: IMKTextInput) -> Bool {
        let req: [String: Any] = [
            "DeleteLearnedCandidate": [
                "session_id": sessionId,
                "candidate_index": index
            ]
        ]
        guard let resp = ipc.send(req) else {
            return false
        }
        return applyResponse(resp, textClient: textClient)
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
            guard compositionLock.acquire() else { return false }
            defer { if !composing { localContext = ""; compositionLock.release() } }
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
        guard compositionLock.acquire() else { return false }
        defer { if !composing { compositionLock.release() } }
        let appName = NSWorkspace.shared.frontmostApplication?.localizedName
        var leftContext = ""
        // Capture once before the first mark, never including the mark itself.
        // Keep this separate from the existing Space-only model context.
        if !composing {
            localContext = ""
            let sel = textClient.selectedRange()
            if sel.location != NSNotFound && sel.location > 0 && sel.length == 0 {
                let len = min(sel.location, 60)
                let range = NSRange(location: sel.location - len, length: len)
                localContext = textClient.attributedSubstring(from: range)?.string ?? ""
            }
        }
        if vk == 0x20 {
            let sel = textClient.selectedRange()
            let mark = textClient.markedRange()
            let end = mark.location == NSNotFound ? sel.location : mark.location
            if end != NSNotFound && end > 0 {
                let len = min(end, 60)
                let range = NSRange(location: end - len, length: len)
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
                    "local_context": localContext,
                    "app_name": appName as Any,
                    "window_title": NSNull(),
                    "caret_rect": NSNull()
                ]
            ]
        ]

        guard let resp = ipc.send(req) else {
            return false
        }
        return applyResponse(resp, textClient: textClient)
    }

    private func applyResponse(_ resp: [String: Any], textClient: IMKTextInput) -> Bool {

        defer { if !composing { compositionLock.release() } }
        if resp["PreserveMarkedText"] != nil { return true }
        if let text = resp["CommitAndPass"] as? String {
            composing = false
            page = CandidatePage()
            AiImeAppState.candidatePanel?.hide()
            textClient.insertText(text, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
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
            updatePanel(update, textClient: textClient)
            return true
        }

        if let commit = resp["Commit"] as? [String: Any],
           let text = commit["text"] as? String {
            composing = false
            page = CandidatePage()
            AiImeAppState.candidatePanel?.hide()
            textClient.insertText(text, replacementRange: NSRange(location: NSNotFound, length: NSNotFound))
            return true
        }

        if let cas = resp["CommitAndStart"] as? [String: Any],
           let commitText = cas["commit_text"] as? String,
           let nextDisplay = cas["next_display_text"] as? String {
            composing = true
            page = CandidatePage()
            AiImeAppState.candidatePanel?.hide()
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
            AiImeAppState.candidatePanel?.hide()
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
        case 117: return (0x2E, nil)    // Forward Delete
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
