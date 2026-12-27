import Foundation

/// Sizes are in points inside the safe area. Buttons keep their full hit region
/// even while the visual handle tucks against the side of the remote picture.
struct AssistantLayout {
    enum Control: Hashable {
        case drag, access, keyboard, files, terminal, rotate, more, collapse, disconnect
    }

    let canvas: CGSize
    let video: CGSize
    let vertical: Bool
    let collapsed: Bool
    let controls: [Control]
    let size: CGSize

    init(canvas: CGSize, video: CGSize = .zero, preferredVertical: Bool?, collapsed: Bool) {
        self.canvas = canvas
        self.video = video
        self.collapsed = collapsed
        let gaps = AssistantPlacement.margins(canvas: canvas, video: video)
        let known = video.width > 0 && video.height > 0 && max(gaps.width, gaps.height) >= 8
        let wantsVertical = preferredVertical ?? (known ? gaps.width > gaps.height : canvas.width > canvas.height)
        // Six keys plus a three-point inset on either end. A keyboard may
        // reduce the usable height to less than one row of desktop icons.
        vertical = canvas.height >= 270 && (wantsVertical || canvas.width < 270)
        if collapsed {
            controls = []
            size = CGSize(width: 44, height: min(76, canvas.height))
            return
        }
        let span = vertical ? canvas.height : canvas.width
        var items: [Control] = []
        if span >= 270 { items.append(.drag) }
        if span >= 402 { items.append(.access) }
        items += [.keyboard, .files, .terminal]
        if span >= 314 && min(canvas.width, canvas.height) >= 270 { items.append(.rotate) }
        items += [.more, .collapse]
        if span >= 358 { items.append(.disconnect) }
        controls = items
        let extent = CGFloat(items.count) * 44 + 6
        size = vertical ? CGSize(width: 50, height: extent) : CGSize(width: extent, height: 50)
    }

    func oppositeAnchor(from frame: CGRect) -> CGPoint {
        if vertical || collapsed {
            return CGPoint(x: frame.midX <= canvas.width / 2 ? 1 : 0,
                           y: frame.midY / max(1, canvas.height))
        }
        return CGPoint(x: frame.midX / max(1, canvas.width),
                       y: frame.midY <= canvas.height / 2 ? 1 : 0)
    }

    func frame(anchor: CGPoint?) -> CGRect {
        let center = AssistantPlacement.center(canvas: canvas, video: video, toolbar: size,
                                               vertical: vertical, collapsed: collapsed, anchor: anchor)
        return CGRect(x: center.x - size.width / 2, y: center.y - size.height / 2,
                      width: size.width, height: size.height)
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

    init(size: CGSize, largeType: Bool) {
        let rail = SidebarLayout(width: size.width, compactHeight: size.height < 480,
                                 largeType: largeType, labelsFit: size.height >= 360)
        leading = rail.leading
        // Each button needs 44 points plus two points of spacing. Include
        // the flexible spacer above power and both four-point outside insets.
        separateDisconnect = !leading || size.height >= 100
        directAlternate = leading && (146..<200).contains(size.height)
        if !leading { navigation = .header }
        else if size.height < 200 { navigation = .menu }
        else if size.height < 304 { navigation = .compactRail }
        else { navigation = .fullRail }
        labeled = rail.labeled
        captions = navigation == .fullRail && !labeled && !largeType && size.height >= 328
        barWidth = rail.sidebarWidth
        contentSize = CGSize(width: max(0, size.width - (leading ? barWidth + 1 : 0)),
                             height: max(0, size.height - (leading ? 0 : 53)))
        splitFiles = contentSize.width >= 620 && !largeType
    }
}

/// Keep room for the active command, lock, send and keyboard dismissal.
/// Long windows can share a row. Small keyboards get a shortcut menu.
struct TerminalLayout {
    let separateKeys: Bool
    let inlineKeys: CGFloat?
    let inlineNotice: Bool
    let inset: CGFloat

    init(size: CGSize, lineHeight: CGFloat, largeType: Bool = false, notice: Bool = false) {
        inlineNotice = notice && size.height < 180
        if size.width >= 580 && (size.height < 500 || size.width >= 920) && !largeType {
            let reserve: CGFloat = size.height < 180 ? 388 : 344
            inlineKeys = min(580, size.width * 0.57, size.width - reserve)
        } else {
            inlineKeys = nil
        }
        let usableHeight = size.height - (notice && !inlineNotice ? 44 : 0)
        separateKeys = inlineKeys == nil && usableHeight >= max(240, 104 + 4 * lineHeight + 20)
        inset = size.height < 160 ? 4 : 10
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
        let room = height - 2 * inset - 3 * 6
        captions = !labeled && !largeType && room >= 4 * 52
        brand = room >= 4 * (captions ? 52 : 44) + 6 + 44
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
