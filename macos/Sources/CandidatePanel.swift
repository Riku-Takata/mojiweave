import Cocoa

/// Non-activating floating candidate popup rendered directly from `CandidatePage`.
/// Avoids IMKCandidates' internal selection state so the highlighted row always
/// matches `ime-engine`'s `selected_index`.
final class CandidatePanel: NSPanel {
    private let effectView = NSVisualEffectView()
    private let listView = CandidateListView()

    init() {
        super.init(
            contentRect: NSRect(x: 0, y: 0, width: 220, height: 40),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)) + 1)
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        ignoresMouseEvents = false

        effectView.material = .popover
        effectView.blendingMode = .behindWindow
        effectView.state = .active
        effectView.wantsLayer = true
        effectView.layer?.cornerRadius = 8
        effectView.layer?.masksToBounds = true
        effectView.layer?.borderWidth = 0.5
        effectView.layer?.borderColor = NSColor.separatorColor.cgColor
        effectView.autoresizingMask = [.width, .height]

        listView.autoresizingMask = [.width, .height]
        effectView.addSubview(listView)
        contentView = effectView
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    func show(
        page: CandidatePage,
        caretRect: NSRect,
        onSelectRow: @escaping (Int) -> Void,
        onDeleteRow: ((Int) -> Void)? = nil
    ) {
        guard !page.rows.isEmpty else {
            hide()
            return
        }
        listView.onSelectRow = onSelectRow
        listView.onDeleteRow = onDeleteRow
        let size = listView.update(page: page)
        let origin = Self.panelOrigin(for: size, near: caretRect)
        setFrame(NSRect(origin: origin, size: size), display: true)
        effectView.frame = NSRect(origin: .zero, size: size)
        listView.frame = NSRect(origin: .zero, size: size)
        orderFrontRegardless()
    }

    func hide() {
        listView.onSelectRow = nil
        listView.onDeleteRow = nil
        orderOut(nil)
    }

    private static func panelOrigin(for panelSize: NSSize, near caretRect: NSRect) -> NSPoint {
        let mouse = NSEvent.mouseLocation
        let lookupPoint = CandidatePage.isValidCaretRect(caretRect) ? caretRect.origin : mouse
        let screen = NSScreen.screens.first(where: { $0.frame.contains(lookupPoint) })
            ?? NSScreen.main
            ?? NSScreen.screens.first
        let bounds = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        return CandidatePage.panelOrigin(
            for: panelSize,
            near: caretRect,
            fallbackPoint: mouse,
            in: bounds
        )
    }
}

private final class CandidateListView: NSView {
    private let padX: CGFloat = 6
    private let padY: CGFloat = 6
    private let rowHeight: CGFloat = 26
    private let headerHeight: CGFloat = 20
    private let badgeWidth: CGFloat = 22
    private let minWidth: CGFloat = 180
    private let maxWidth: CGFloat = 420

    private let rowFont = NSFont.systemFont(ofSize: 14, weight: .regular)
    private let badgeFont = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .medium)
    private let headerFont = NSFont.systemFont(ofSize: 11, weight: .medium)
    private let deleteFont = NSFont.systemFont(ofSize: 12, weight: .semibold)

    private var page = CandidatePage()
    var onSelectRow: ((Int) -> Void)?
    var onDeleteRow: ((Int) -> Void)?

    override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private var headerText: String? {
        var parts: [String] = []
        if let clause = page.clauseHeader, !clause.isEmpty {
            parts.append(clause)
        }
        if page.isLearnedRow(page.selectedRow) {
            parts.append("Shift+⌫ 学習削除")
        }
        if page.pageCount > 1 {
            parts.append("\(page.pageNumber)/\(page.pageCount)")
        }
        return parts.isEmpty ? nil : parts.joined(separator: "  ")
    }

    func update(page: CandidatePage) -> NSSize {
        self.page = page
        let header = headerText
        let rowAttrs: [NSAttributedString.Key: Any] = [.font: rowFont]
        let headerAttrs: [NSAttributedString.Key: Any] = [.font: headerFont]

        var contentWidth = minWidth - padX * 2
        for (index, text) in page.rows.enumerated() {
            let textWidth = (text as NSString).size(withAttributes: rowAttrs).width
            let trailing: CGFloat = page.isLearnedRow(index) ? CandidatePage.deleteButtonSize + 10 : 0
            contentWidth = max(contentWidth, badgeWidth + textWidth + 20 + trailing)
        }
        if let header {
            let hw = (header as NSString).size(withAttributes: headerAttrs).width
            contentWidth = max(contentWidth, hw + 16)
        }

        let width = min(ceil(contentWidth + padX * 2), maxWidth)
        let headerBlock = header != nil ? headerHeight + 4 : 0
        let height = padY * 2 + headerBlock + CGFloat(page.rows.count) * rowHeight
        needsDisplay = true
        return NSSize(width: width, height: height)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)

        var y = padY
        if let header = headerText {
            let headerRect = NSRect(x: padX + 6, y: y + 2, width: bounds.width - (padX + 6) * 2, height: headerHeight - 2)
            let para = NSMutableParagraphStyle()
            para.lineBreakMode = .byTruncatingTail
            let attrs: [NSAttributedString.Key: Any] = [
                .font: headerFont,
                .foregroundColor: NSColor.secondaryLabelColor,
                .paragraphStyle: para
            ]
            (header as NSString).draw(in: headerRect, withAttributes: attrs)
            y += headerHeight
            NSColor.separatorColor.setFill()
            NSRect(x: padX, y: y, width: bounds.width - padX * 2, height: 0.5).fill()
            y += 4
        }

        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byTruncatingTail

        for (index, text) in page.rows.enumerated() {
            let rowRect = NSRect(x: padX, y: y, width: bounds.width - padX * 2, height: rowHeight)
            let isSelected = (index == page.selectedRow)
            let isLearned = page.isLearnedRow(index)

            if isSelected {
                NSColor.controlAccentColor.setFill()
                NSBezierPath(roundedRect: rowRect, xRadius: 5, yRadius: 5).fill()
            }

            let badgeAttrs: [NSAttributedString.Key: Any] = [
                .font: badgeFont,
                .foregroundColor: isSelected ? NSColor.white.withAlphaComponent(0.85) : NSColor.secondaryLabelColor
            ]
            let badgeText = "\(index + 1)" as NSString
            let badgeSize = badgeText.size(withAttributes: badgeAttrs)
            let badgeOrigin = NSPoint(
                x: rowRect.minX + 8,
                y: rowRect.minY + floor((rowHeight - badgeSize.height) / 2)
            )
            badgeText.draw(at: badgeOrigin, withAttributes: badgeAttrs)

            let textAttrs: [NSAttributedString.Key: Any] = [
                .font: rowFont,
                .foregroundColor: isSelected ? NSColor.white : NSColor.labelColor,
                .paragraphStyle: para
            ]
            let trailingReserve: CGFloat = isLearned ? CandidatePage.deleteButtonSize + 10 : 0
            let textHeight = (text as NSString).size(withAttributes: textAttrs).height
            let textRect = NSRect(
                x: rowRect.minX + badgeWidth + 6,
                y: rowRect.minY + floor((rowHeight - textHeight) / 2),
                width: max(0, rowRect.width - badgeWidth - 14 - trailingReserve),
                height: textHeight + 2
            )
            (text as NSString).draw(in: textRect, withAttributes: textAttrs)

            if isLearned {
                let btnRect = CandidatePage.deleteButtonRect(in: rowRect)
                let glyphAttrs: [NSAttributedString.Key: Any] = [
                    .font: deleteFont,
                    .foregroundColor: isSelected
                        ? NSColor.white.withAlphaComponent(0.85)
                        : NSColor.tertiaryLabelColor
                ]
                let glyph = "×" as NSString
                let glyphSize = glyph.size(withAttributes: glyphAttrs)
                let glyphOrigin = NSPoint(
                    x: btnRect.minX + floor((btnRect.width - glyphSize.width) / 2),
                    y: btnRect.minY + floor((btnRect.height - glyphSize.height) / 2)
                )
                glyph.draw(at: glyphOrigin, withAttributes: glyphAttrs)
            }

            y += rowHeight
        }
    }

    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        let headerBlock = headerText != nil ? headerHeight + 4 : 0
        let relY = point.y - padY - headerBlock
        guard relY >= 0 else { return }
        let index = Int(relY / rowHeight)
        guard page.rows.indices.contains(index) else { return }
        let rowY = padY + headerBlock + CGFloat(index) * rowHeight
        let rowRect = NSRect(x: padX, y: rowY, width: bounds.width - padX * 2, height: rowHeight)
        if page.isLearnedRow(index), CandidatePage.deleteButtonRect(in: rowRect).contains(point) {
            onDeleteRow?(index)
        } else {
            onSelectRow?(index)
        }
    }
}
