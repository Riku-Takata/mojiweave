import Foundation

/// Match the engine's seven quick-selection keys. Decorations stay out of IPC.
struct CandidatePage {
    static let keyCodes = [18, 19, 20, 21, 23, 22, 26]
    let rows: [String]
    let selectedRow: Int

    init(candidates: [String] = [], selected: Int = 0) {
        guard candidates.indices.contains(selected) else {
            rows = []
            selectedRow = 0
            return
        }
        let size = Self.keyCodes.count
        let start = selected / size * size
        selectedRow = selected - start
        rows = (start..<min(start + size, candidates.count)).map {
            ($0 == selected ? "▶ " : "　") + candidates[$0]
        }
    }

    func selectionKey(for row: String) -> Int? {
        guard let index = rows.firstIndex(of: row) else { return nil }
        return 0x31 + index
    }
}
