import Foundation

/// Match the engine's seven quick-selection keys for the custom candidate panel.
struct CandidatePage: Equatable {
    static let pageSize = 7
    let rows: [String]
    let selectedRow: Int
    let pageNumber: Int
    let pageCount: Int
    let clauseHeader: String?

    init(candidates: [String] = [], selected: Int = 0, clauseHeader: String? = nil) {
        guard candidates.indices.contains(selected) else {
            rows = []
            selectedRow = 0
            pageNumber = 0
            pageCount = 0
            self.clauseHeader = nil
            return
        }
        let size = Self.pageSize
        let pageIndex = selected / size
        let start = pageIndex * size
        selectedRow = selected - start
        pageNumber = pageIndex + 1
        pageCount = (candidates.count + size - 1) / size
        rows = Array(candidates[start..<min(start + size, candidates.count)])
        self.clauseHeader = clauseHeader
    }

    func selectionKey(forRow index: Int) -> Int? {
        guard rows.indices.contains(index) else { return nil }
        return 0x31 + index
    }
}
