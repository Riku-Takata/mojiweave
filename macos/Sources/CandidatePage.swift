import Foundation

/// Match the engine's seven quick-selection keys while keeping IMKCandidates rows clean
/// so the native macOS selection highlight stays synchronized without full panel reloads.
struct CandidatePage: Equatable {
    static let keyCodes = [18, 19, 20, 21, 23, 22, 26]
    let rows: [String]
    let selectedRow: Int

    enum PanelSync: Equatable {
        case hide
        case reload(selectRow: Int)
        case move(delta: Int)
    }

    init(candidates: [String] = [], selected: Int = 0) {
        guard candidates.indices.contains(selected) else {
            rows = []
            selectedRow = 0
            return
        }
        let size = Self.keyCodes.count
        let start = selected / size * size
        selectedRow = selected - start
        rows = Array(candidates[start..<min(start + size, candidates.count)])
    }

    func selectionKey(for row: String) -> Int? {
        guard let index = rows.firstIndex(of: row) else { return nil }
        return 0x31 + index
    }

    func syncAction(from previous: CandidatePage, panelVisible: Bool) -> PanelSync {
        guard !rows.isEmpty else { return .hide }
        if panelVisible && previous.rows == rows {
            return .move(delta: selectedRow - previous.selectedRow)
        }
        return .reload(selectRow: selectedRow)
    }
}
