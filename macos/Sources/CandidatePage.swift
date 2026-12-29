import CoreGraphics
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

    /// Rejects sentinel `(0, 0)` and non-finite rects returned by apps that don't expose caret geometry.
    static func isValidCaretRect(_ rect: CGRect) -> Bool {
        guard rect.origin.x.isFinite, rect.origin.y.isFinite,
              rect.size.width.isFinite, rect.size.height.isFinite else {
            return false
        }
        if abs(rect.origin.x) < 1 && abs(rect.origin.y) < 1 {
            return false
        }
        return true
    }

    /// Places the candidate popup above the input caret by default (falling back below
    /// only when near the top of the screen) and clamps within `bounds`.
    static func panelOrigin(
        for panelSize: CGSize,
        near caretRect: CGRect,
        fallbackPoint: CGPoint,
        in bounds: CGRect
    ) -> CGPoint {
        let anchor: CGRect
        if isValidCaretRect(caretRect) {
            anchor = caretRect
        } else {
            anchor = CGRect(x: fallbackPoint.x, y: fallbackPoint.y, width: 1, height: 18)
        }

        let gap: CGFloat = 6
        let margin: CGFloat = 6
        var x = anchor.minX
        var y = anchor.maxY + gap

        if y + panelSize.height > bounds.maxY - margin {
            y = anchor.minY - panelSize.height - gap
        }
        x = min(max(x, bounds.minX + margin), bounds.maxX - panelSize.width - margin)
        y = min(max(y, bounds.minY + margin), bounds.maxY - panelSize.height - margin)
        return CGPoint(x: floor(x), y: floor(y))
    }
}
