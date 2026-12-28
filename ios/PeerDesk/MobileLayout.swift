import Foundation

/// Called only with the safe-area canvas. A 48-point hit region remains
/// available even when the grabber has faded into the edge.
struct AssistantLayout {
    enum Control: Hashable {
        case access, keyboard, files, terminal, rotate, session, disconnect
    }
    enum Edge: CaseIterable {
        case top, right, bottom, left
        var side: Bool { self == .left || self == .right }

        static func nearest(to point: CGPoint, in area: CGSize) -> Self {
            let horizontal = min(point.x, area.width - point.x)
            let vertical = min(point.y, area.height - point.y)
            if vertical <= horizontal { return point.y < area.height / 2 ? .top : .bottom }
            return point.x < area.width / 2 ? .left : .right
        }
    }

    let canvas: CGSize
    let vertical: Bool
    let collapsed: Bool
    let controls: [Control]
    let size: CGSize
    let labeled: Bool
    private let expandedDetails: Bool
    let cell: CGFloat
    var canRotateBar: Bool { min(canvas.width, canvas.height) >= 344 }
    var canScroll: Bool { CGFloat(controls.count) * cell > (vertical ? size.height : size.width) - 142 + 1 }

    init(canvas: CGSize, preferredVertical: Bool? = nil, collapsed: Bool, largeType: Bool = false) {
        self.canvas = canvas
        self.collapsed = collapsed
        vertical = preferredVertical == true && min(canvas.width, canvas.height) >= 344
        let span = vertical ? canvas.height : canvas.width
        expandedDetails = largeType && canvas.height >= 375
        labeled = !largeType && min(canvas.width, canvas.height) >= 290
        controls = [.access, .keyboard, .rotate, .files, .terminal, .session] +
            (canvas.width > canvas.height ? [.disconnect] : [])
        let port = canvas.height > canvas.width || vertical
        let compact = port || span < 645
        let extent: CGFloat
        if compact {
            extent = max(0, min(port ? 374 : 474, span - (port ? 18 : 36)))
            let space = extent - 142
            let slots: CGFloat = port ? (space >= 202 ? 4.5 : 3.5) : 6.5
            cell = max(44, space / slots)
        } else {
            cell = 47
            extent = CGFloat(controls.count) * cell + 142
        }
        let cross = min(labeled ? 60.0 : 52.0, vertical ? canvas.width : canvas.height)
        size = vertical ? CGSize(width: cross, height: extent) : CGSize(width: extent, height: cross)
    }

    func edge(anchor: CGPoint?) -> Edge {
        guard let anchor else { return .top }
        return Edge.nearest(to: CGPoint(x: anchor.x * canvas.width, y: anchor.y * canvas.height), in: canvas)
    }

    func oppositeAnchor(from frame: CGRect) -> CGPoint {
        let side = collapsed ? frame.height > frame.width : vertical
        if side {
            return CGPoint(x: frame.midX <= canvas.width / 2 ? 1 : 0,
                           y: frame.midY / max(1, canvas.height))
        }
        return CGPoint(x: frame.midX / max(1, canvas.width),
                       y: frame.midY <= canvas.height / 2 ? 1 : 0)
    }

    func frame(anchor: CGPoint?) -> CGRect {
        let x = (anchor?.x ?? 0.5) * canvas.width
        let y = (anchor?.y ?? 0) * canvas.height
        if collapsed {
            let edge = edge(anchor: anchor)
            let width = min(edge.side ? 48 : 100, canvas.width)
            let height = min(edge.side ? 100 : 48, canvas.height)
            let left = min(max(0, x - width / 2), canvas.width - width)
            let top = min(max(0, y - height / 2), canvas.height - height)
            return CGRect(x: edge.side ? (edge == .left ? 0 : canvas.width - width) : left,
                          y: edge.side ? top : (edge == .top ? 0 : canvas.height - height),
                          width: width, height: height)
        }
        let dx = min(8, max(0, (canvas.width - size.width) / 2))
        let dy = min(8, max(0, (canvas.height - size.height) / 2))
        return CGRect(x: min(canvas.width - size.width - dx, max(dx, x - size.width / 2)),
                      y: min(canvas.height - size.height - dy, max(dy, y - size.height / 2)),
                      width: size.width, height: size.height)
    }

    /// Stay next to the meter even in landscape. Only the panel contents
    /// scroll when the available side is shorter than the preferred height.
    func meterX(in toolbar: CGRect) -> CGFloat {
        vertical ? toolbar.midX : toolbar.minX + 5 + 44 + 22
    }

    func detailFrame(anchor: CGPoint?) -> CGRect {
        let toolbar = frame(anchor: anchor)
        let upper = toolbar.minY - 16
        let lower = canvas.height - toolbar.maxY - 16
        let portrait = canvas.height > canvas.width
        let width = max(0, min(portrait ? 338 : 302, canvas.width - (portrait ? 22 : 16)))
        let preferred: CGFloat = expandedDetails ? 275 : 198
        let above = lower < preferred && upper > lower
        let height = min(preferred, max(upper, lower))
        // Match the strip's leading edge. Centering the entire sheet on the
        // signal pushes it noticeably to the left on a landscape phone.
        let leading = vertical ? meterX(in: toolbar) - width / 2 : toolbar.minX
        let x = max(0, min(max(8, leading), canvas.width - width - 8))
        if height < 120 || vertical {
            let h = max(0, min(preferred, canvas.height - 16))
            return CGRect(x: x, y: (canvas.height - h) / 2, width: width, height: h)
        }
        let y = above ? toolbar.minY - 8 - height : toolbar.maxY + 8
        return CGRect(x: x, y: y, width: width, height: height)
    }
}

/// Move chrome to the leading edge when height is precious or the window
/// can afford a labeled sidebar. The remaining width determines file panes.
struct ToolWorkspaceLayout {
    enum Navigation { case header, menu, compactRail, fullRail }
    let navigation: Navigation
    let separateDisconnect: Bool
    let directAlternate: Bool
    let captions: Bool
    let leading: Bool
    let labeled: Bool
    let barWidth: CGFloat
    let contentSize: CGSize
    let splitFiles: Bool

    init(size: CGSize, largeType: Bool, terminal: Bool = false) {
        let rail = SidebarLayout(width: size.width, compactHeight: size.height < 480,
                                 largeType: largeType, labelsFit: size.height >= 360)
        leading = rail.leading
        // Each button needs 44 points plus two points of spacing. Include
        // the flexible spacer above power and both four-point outside insets.
        separateDisconnect = !leading || size.height >= 100
        directAlternate = leading && (146..<200).contains(size.height)
        if !leading { navigation = .header }
        else if size.height < 200 { navigation = .menu }
        else if size.height < 304 || (terminal && size.height < 480) { navigation = .compactRail }
        else { navigation = .fullRail }
        labeled = rail.labeled && navigation == .fullRail
        captions = navigation == .fullRail && !labeled && !largeType && size.height >= 328
        barWidth = leading && !labeled ? 60 : rail.sidebarWidth
        contentSize = CGSize(width: max(0, size.width - (leading ? barWidth + 1 : 0)),
                             height: max(0, size.height - (leading ? (navigation == .fullRail ? 49 : 0) : 53)))
        splitFiles = contentSize.width >= 620 && !largeType
    }
}

/// The editor lives at the remote cursor. The only toolbar outside
/// the terminal moves to the side on short, wide keyboards.
struct TerminalLayout {
    let inlineNotice: Bool
    let inset: CGFloat
    let stripHeight: CGFloat
    let sideKeys: Bool

    init(size: CGSize, notice: Bool = false) {
        inlineNotice = notice && size.height < 180
        sideKeys = size.height < 224 && size.width >= 398
        inset = size.height < 224 ? 4 : size.height < 480 ? 8 : 14
        stripHeight = sideKeys ? 0 : size.height < 480 ? 44 : 54
    }

    /// Clamp stale coordinates while a new grid propagates after rotation.
    /// If the host hides its cursor we still accept input at the last line.
    static func insertion(screen: TerminalFrame, available: CGSize, cell: CGSize) -> CGPoint {
        let col = min(max(0, screen.cursorCol ?? 0), max(0, screen.cols))
        let row = min(max(0, screen.cursorRow ?? (screen.rows - 1)), max(0, screen.rows - 1))
        let x = CGFloat(col) * cell.width
        let y = CGFloat(row + screen.historyOffset) * cell.height
        return CGPoint(x: x + cell.width > available.width + 0.5 ? 0 : x,
                       y: x + cell.width > available.width + 0.5 ? y + cell.height : y)
    }
}

struct TerminalGrid: Equatable {
    let columns: Int
    let rows: Int

    init(columns: Int, rows: Int) {
        self.columns = min(256, max(8, columns))
        self.rows = min(128, max(2, rows))
    }

    init(available: CGSize, cell: CGSize) {
        self.init(columns: Int(available.width / max(1, cell.width)),
                  rows: Int(available.height / max(1, cell.height)))
    }
}

/// Use the size class for phone landscape so a keyboard never moves the
/// tabs on a portrait phone or in an iPad split view.
struct SidebarLayout {
    let leading: Bool
    let labeled: Bool
    let sidebarWidth: CGFloat

    init(width: CGFloat, compactHeight: Bool, largeType: Bool, labelsFit: Bool? = nil) {
        leading = width >= 700 || (compactHeight && width >= 480)
        labeled = width >= 900 && (labelsFit ?? !compactHeight) && !largeType
        sidebarWidth = leading ? (labeled ? 172 : 60) : 0
    }
}

/// A captioned icon occupies 52 points instead of 44. Give the four
/// destinations priority over the brand as the keyboard takes more room.
struct HomeRailLayout {
    let captions: Bool
    let brand: Bool
    let inset: CGFloat

    init(height: CGFloat, labeled: Bool, largeType: Bool) {
        inset = labeled ? 18 : 8
        let room = height - 2 * inset - 18
        captions = !labeled && !largeType && room >= 4 * 52
        let buttonHeight: CGFloat = captions ? 52 : 44
        brand = room >= 4 * buttonHeight + 6 + 44
    }
}

/// A device list may be the whole page or the left column beside options.
/// Reserve space for names and codes before putting shortcuts on their row.
struct DevicePageLayout {
    static let optionsWidth: CGFloat = 304
    static let gap: CGFloat = 24
    var pageWidth: CGFloat { columnWidth + (twoColumns ? Self.optionsWidth + Self.gap : 0) }
    let margin: CGFloat
    let twoColumns: Bool
    let columnWidth: CGFloat
    let inlineDeviceActions: Bool
    let inlineFilters: Bool

    init(width: CGFloat, largeType: Bool, hasOptions: Bool = true) {
        margin = width < 370 ? 16 : width < 720 ? 20 : 32
        let available = max(0, width - 2 * margin)
        twoColumns = hasOptions && available >= 780 && !largeType
        let maximum: CGFloat = twoColumns ? 792 : hasOptions ? 680 : 960
        columnWidth = min(maximum, max(0, available - (twoColumns ? Self.optionsWidth + Self.gap : 0)))
        inlineDeviceActions = columnWidth >= 600 && !largeType
        inlineFilters = columnWidth >= 490 && !largeType
    }
}
