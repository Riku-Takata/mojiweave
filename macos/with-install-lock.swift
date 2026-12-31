// Usage: swift with-install-lock.swift runtime-directory installed.app command args...
import Carbon
import Foundation

let args = CommandLine.arguments
guard args.count >= 4 else { exit(64) }
// Pre-lock clients cannot signal in-flight input. On this one migration,
// wait until another input source is selected before replacing the bundle.
let app = args[2]
if FileManager.default.fileExists(atPath: app),
   Bundle(path: app)?.object(forInfoDictionaryKey: "CFBundleVersion") as? String == "1" {
    func usingLegacyIME() -> Bool {
        guard let source = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
              let value = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else { return true }
        let id = Unmanaged<CFString>.fromOpaque(value).takeUnretainedValue() as String
        return id.hasPrefix("com.aiime.inputmethod.AiIme")
    }
    let deadline = Date(timeIntervalSinceNow: 270)
    while usingLegacyIME() {
        guard ProcessInfo.processInfo.environment["MOJIWEAVE_WAIT_FOR_SWITCH"] == "1",
              Date() < deadline else { exit(75) }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 1))
    }
}

let lock = open(args[1] + "/composition.lock", O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0o600)
guard lock >= 0 else { exit(74) }
guard flock(lock, LOCK_EX | LOCK_NB) == 0 else { exit(errno == EWOULDBLOCK ? 75 : 74) }

let child = Process()
child.executableURL = URL(fileURLWithPath: args[3])
child.arguments = Array(args.dropFirst(4))
try child.run()
child.waitUntilExit()
close(lock)
exit(child.terminationStatus)
