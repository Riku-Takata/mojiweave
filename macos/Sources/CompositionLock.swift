import Foundation

/// Shared between active input controllers. The installer needs exclusive
/// access to the same empty file. Closing an fd on process exit releases it.
final class CompositionLock {
    private var fd: Int32 = -1
    private let path: String

    init(path: String = NSHomeDirectory() + "/Library/Application Support/MojiWeave/composition.lock") {
        self.path = path
    }

    func acquire() -> Bool {
        if fd >= 0 { return true }
        let file = open(path, O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0o600)
        guard file >= 0 else { return false }
        guard flock(file, LOCK_SH | LOCK_NB) == 0 else {
            close(file)
            return false
        }
        fd = file
        return true
    }

    func release() {
        if fd >= 0 { close(fd); fd = -1 }
    }

    deinit { release() }
}
