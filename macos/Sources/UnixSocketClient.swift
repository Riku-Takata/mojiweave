import Foundation

/// Lightweight POSIX Unix Domain Socket client speaking NDJSON with `ime-engine`.
final class UnixSocketClient {
    private let socketPath: String
    private var fd: Int32 = -1

    // One client per IMK controller. No clipboard, disk or cross-session storage.
    private var snapshot: String?
    private var pending = ""
    private var converting = false
    private var resetOnConnect = false
    private var displayed = ""
    var markedText: String { displayed + pending }

    func discardComposition() {
        snapshot = nil
        pending = ""
        displayed = ""
        converting = false
    }

    init(socketPath: String = "/tmp/ai-ime-engine.sock") {
        self.socketPath = socketPath
    }

    deinit {
        disconnect()
    }

    func disconnect() {
        if fd >= 0 {
            Darwin.close(fd)
            fd = -1
        }
    }

    private func ensureConnected() -> Bool {
        if fd >= 0 { return true }
        let sock = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard sock >= 0 else { return false }

        // A restarted engine can leave a stale descriptor. Let send() report EPIPE.
        var enabled: Int32 = 1
        guard setsockopt(sock, SOL_SOCKET, SO_NOSIGPIPE, &enabled,
                         socklen_t(MemoryLayout.size(ofValue: enabled))) == 0 else {
            Darwin.close(sock)
            return false
        }

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = socketPath.utf8CString
        let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
        guard pathBytes.count <= maxLen else {
            Darwin.close(sock)
            return false
        }
        withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
            ptr.withMemoryRebound(to: CChar.self, capacity: maxLen) { dest in
                for i in 0..<pathBytes.count {
                    dest[i] = pathBytes[i]
                }
            }
        }

        let res = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(sock, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if res != 0 {
            Darwin.close(sock)
            return false
        }
        var uid: uid_t = 0
        var gid: gid_t = 0
        guard getpeereid(sock, &uid, &gid) == 0, uid == geteuid() else {
            Darwin.close(sock)
            return false
        }
        var timeout = timeval(tv_sec: 4, tv_usec: 0)
        setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &timeout,
                   socklen_t(MemoryLayout.size(ofValue: timeout)))
        self.fd = sock
        return true
    }

    private func sendOnce(_ payload: Data) -> [String: Any]? {
        guard ensureConnected() else { return nil }

        let sent = payload.withUnsafeBytes { buffer -> Bool in
            guard let base = buffer.baseAddress else { return false }
            var offset = 0
            while offset < buffer.count {
                let n = Darwin.send(fd, base.advanced(by: offset), buffer.count - offset, 0)
                if n < 0 && errno == EINTR { continue }
                guard n > 0 else { return false }
                offset += n
            }
            return true
        }
        guard sent else { disconnect(); return nil }

        // One outstanding request. Read the entire reply in blocks, including
        // large candidate lists, without one system call per byte.
        var responseData = Data()
        var bytes = [UInt8](repeating: 0, count: 8192)
        while true {
            let n = Darwin.recv(fd, &bytes, bytes.count, 0)
            if n < 0 && errno == EINTR { continue }
            guard n > 0 else { disconnect(); return nil }
            responseData.append(contentsOf: bytes.prefix(n))
            if bytes[n - 1] == 0x0A { break }
        }

        // Serde encodes unit variants as strings and variants carrying data as objects.
        guard let response = try? JSONSerialization.jsonObject(
            with: responseData, options: .fragmentsAllowed
        ) else { return nil }
        if let name = response as? String, name == "Cancel" || name == "PassThrough" {
            return [name: NSNull()]
        }
        return response as? [String: Any]
    }

    private func restore(_ session: Any) -> Bool {
        if resetOnConnect {
            guard var reset = try? JSONSerialization.data(withJSONObject: ["Reset": ["session_id": session]]) else {
                return false
            }
            reset.append(0x0A)
            guard sendOnce(reset)?["Cancel"] != nil else { return false }
            resetOnConnect = false
        }
        guard let snapshot else { return displayed.isEmpty }
        let request: [String: Any] = ["session_id": session, "snapshot": snapshot, "pending": pending]
        guard var line = try? JSONSerialization.data(withJSONObject: ["Resume": request]) else { return false }
        line.append(0x0A)
        return sendOnce(line)?["restored"] as? Bool == true
    }

    private func remember(_ response: [String: Any]) {
        if response["Commit"] != nil || response["Cancel"] != nil {
            discardComposition()
            return
        }
        for (key, field) in [("UpdateComposition", "display_text"),
                             ("CommitAndStart", "next_display_text"), ("UndoCommit", "restore_display")] {
            if let body = response[key] as? [String: Any], let text = body[field] as? String {
                displayed = text
                pending = ""
                converting = !(body["candidates"] as? [Any] ?? []).isEmpty
                snapshot = body["recovery"] as? String
                return
            }
        }
    }

    func send(_ request: [String: Any]) -> [String: Any]? {
        guard let body = request.values.first as? [String: Any], let session = body["session_id"],
              var data = try? JSONSerialization.data(withJSONObject: request) else { return nil }
        if request["Reset"] != nil { discardComposition() }
        data.append(0x0A)
        for _ in 0..<2 {
            if fd < 0 && !restore(session) {
                disconnect()
                break
            }
            if let response = sendOnce(data) {
                remember(response)
                return response
            }
            disconnect()
        }

        // launchd may still be starting the engine. Keep new printable input
        // visible and editable until the next successful reconnect.
        guard request["KeyDown"] != nil, !displayed.isEmpty, let vk = body["vkey"] as? Int else {
            return nil
        }
        if vk == 13 {
            resetOnConnect = true
            let text = markedText
            discardComposition()
            return ["Commit": ["text": text]]
        }
        if vk == 27 {
            resetOnConnect = true
            discardComposition()
            return ["Cancel": NSNull()]
        }
        if vk == 8 && !pending.isEmpty {
            pending.removeLast()
        } else if let ch = body["ch"] as? String, !ch.isEmpty {
            if converting {
                // Finish the exact selection and let the host handle the new
                // key if the engine cannot start the next composition yet.
                resetOnConnect = true
                let text = markedText
                discardComposition()
                return ["CommitAndPass": text]
            }
            pending += ch
        } else {
            // Never pass a key through to replace the whole marked range.
            return ["PreserveMarkedText": NSNull()]
        }
        return ["UpdateComposition": ["display_text": markedText]]
    }
}
