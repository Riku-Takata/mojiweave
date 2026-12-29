import Foundation

/// Lightweight POSIX Unix Domain Socket client speaking NDJSON with `ime-engine`.
final class UnixSocketClient {
    private let socketPath: String
    private var fd: Int32 = -1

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
        self.fd = sock
        return true
    }

    private func sendOnce(_ payload: Data) -> [String: Any]? {
        guard ensureConnected() else { return nil }

        let written = payload.withUnsafeBytes { rawBuf -> Int in
            guard let base = rawBuf.baseAddress else { return -1 }
            return Darwin.send(fd, base, payload.count, 0)
        }
        if written != payload.count {
            disconnect()
            return nil
        }

        var responseData = Data()
        var byte: UInt8 = 0
        while true {
            let n = Darwin.recv(fd, &byte, 1, 0)
            if n <= 0 {
                disconnect()
                return nil
            }
            if byte == 0x0A { // '\n'
                break
            }
            responseData.append(byte)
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

    /// Sends a JSON request object and returns the parsed JSON response.
    /// Automatically retries once on a stale socket so the first keystroke is never dropped.
    func send(_ requestObject: [String: Any]) -> [String: Any]? {
        guard var data = try? JSONSerialization.data(withJSONObject: requestObject) else {
            return nil
        }
        data.append(0x0A)
        let hadExisting = fd >= 0
        if let resp = sendOnce(data) {
            return resp
        }
        if hadExisting && fd < 0 {
            return sendOnce(data)
        }
        return nil
    }
}
