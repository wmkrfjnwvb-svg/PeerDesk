import Foundation

struct ConnectionForm {
    private var digits = ""
    var password = ""
    var server = "" {
        didSet {
            if oldValue.trimmingCharacters(in: .whitespacesAndNewlines) != endpoint {
                password = ""
            }
        }
    }
    var endpoint: String { server.trimmingCharacters(in: .whitespacesAndNewlines) }
    var code: String {
        get { digits }
        set {
            let next = String(newValue.filter { $0.isASCII && $0.isNumber }.prefix(9))
            if digits != next { password = "" }
            digits = next
        }
    }
    var ready: Bool {
        digits.count == 9 && !password.isEmpty && !password.utf8.contains(0) && !server.utf8.contains(0)
    }
}

extension String {
    /// The wire limit for a text event is 128 UTF-8 bytes. Never split a scalar across events.
    var inputPackets: [String] {
        var packets: [String] = []
        var current = ""
        for scalar in unicodeScalars {
            if current.utf8.count + scalar.utf8.count > 128 {
                packets.append(current)
                current = ""
            }
            current.unicodeScalars.append(scalar)
        }
        if !current.isEmpty { packets.append(current) }
        return packets
    }
}

enum AssistantPlacement {
    static func margins(canvas: CGSize, video: CGSize) -> CGSize {
        let aspect = video.width > 0 && video.height > 0 ? video.width / video.height : 16.0 / 9.0
        return CGSize(width: max(0, canvas.width - canvas.height * aspect) / 2,
                      height: max(0, canvas.height - canvas.width / aspect) / 2)
    }

    // Aim for the lower or leading letterbox. Give up outer padding before
    // taking space from the picture. The video and its input mapping stay fixed.
    static func center(canvas: CGSize, video: CGSize, toolbar: CGSize, vertical: Bool,
                       collapsed: Bool, anchor: CGPoint?) -> CGPoint {
        let gap = margins(canvas: canvas, video: video)
        let defaultX = toolbar.width / 2 + min(7, max(0, gap.width - toolbar.width) / 2)
        let bottomSpace = max(0, gap.height - toolbar.height)
        let defaultY = canvas.height - toolbar.height / 2 - bottomSpace + min(8, bottomSpace / 2)
        let initial = vertical ? CGPoint(x: defaultX, y: canvas.height / 2)
                               : CGPoint(x: canvas.width / 2, y: defaultY)
        let point = anchor.map { CGPoint(x: $0.x * canvas.width, y: $0.y * canvas.height) } ?? initial
        let halfWidth = min(canvas.width, max(44, toolbar.width)) / 2
        let halfHeight = min(canvas.height, max(44, toolbar.height)) / 2
        let edge = point.x <= canvas.width / 2 ? halfWidth : canvas.width - halfWidth
        return CGPoint(x: collapsed ? edge : min(canvas.width - halfWidth, max(halfWidth, point.x)),
                       y: min(canvas.height - halfHeight, max(halfHeight, point.y)))
    }
}

struct DesktopGeometry {
    enum ZoomRange { case minimum, adjustable, maximum }
    enum ZoomChange { case smaller, larger, fit }
    private static let maximumZoom: CGFloat = 5
    private(set) var rect: CGRect = .zero
    private var canvas: CGSize = .zero
    private var video: CGSize = .zero
    private var magnification: CGFloat = 1
    private var focus = CGPoint(x: 0.5, y: 0.5)
    var zoomRange: ZoomRange {
        if magnification <= 1 { return .minimum }
        return magnification >= Self.maximumZoom ? .maximum : .adjustable
    }

    mutating func apply(_ change: ZoomChange) {
        let center = CGPoint(x: canvas.width / 2, y: canvas.height / 2)
        switch change {
        case .smaller: zoom(1 / 1.5, around: center)
        case .larger: zoom(1.5, around: center)
        case .fit: fit()
        }
    }

    mutating func resize(canvas: CGSize, video: CGSize) {
        guard self.canvas != canvas || self.video != video else { return }
        let sameCanvas = self.canvas == canvas
        let oldAspect = self.video.width / max(1, self.video.height)
        self.canvas = canvas
        self.video = video
        guard canvas.width > 0, canvas.height > 0, video.width > 0, video.height > 0 else {
            rect = .zero
            return
        }
        let aspect = video.width / video.height
        guard abs(oldAspect - aspect) < 0.001 else { fit(); return }
        if sameCanvas && !rect.isEmpty { return }
        place()
    }

    mutating func fit() {
        magnification = 1
        focus = CGPoint(x: 0.5, y: 0.5)
        place()
    }

    // Preserve the user's last focus across transient keyboard and rotation
    // frames. A temporary centered letterbox must not overwrite it.
    private mutating func place() {
        guard canvas.width > 0, canvas.height > 0, video.width > 0, video.height > 0 else {
            rect = .zero
            return
        }
        let width = fitSize.width * magnification
        let height = fitSize.height * magnification
        rect = CGRect(x: canvas.width / 2 - focus.x * width,
                      y: canvas.height / 2 - focus.y * height, width: width, height: height)
        constrain()
    }

    private mutating func rememberFocus() {
        if rect.width > canvas.width { focus.x = (canvas.width / 2 - rect.minX) / rect.width }
        if rect.height > canvas.height { focus.y = (canvas.height / 2 - rect.minY) / rect.height }
    }

    private var fitSize: CGSize {
        let ratio = min(canvas.width / video.width, canvas.height / video.height)
        return CGSize(width: video.width * ratio, height: video.height * ratio)
    }

    mutating func zoom(_ factor: CGFloat, around anchor: CGPoint) {
        guard !rect.isEmpty, factor.isFinite, factor > 0 else { return }
        let next = min(Self.maximumZoom, max(1, magnification * factor))
        if next == 1 { fit(); return }
        let scale = next / magnification
        magnification = next
        rect = CGRect(x: anchor.x + (rect.minX - anchor.x) * scale,
                      y: anchor.y + (rect.minY - anchor.y) * scale,
                      width: rect.width * scale, height: rect.height * scale)
        constrain()
        rememberFocus()
    }

    mutating func pan(_ x: CGFloat, _ y: CGFloat) {
        guard !rect.isEmpty, x.isFinite, y.isFinite else { return }
        rect = rect.offsetBy(dx: x, dy: y)
        constrain()
        rememberFocus()
    }

    private mutating func constrain() {
        func edge(_ start: CGFloat, _ length: CGFloat, _ available: CGFloat) -> CGFloat {
            let gap = available - length
            return gap >= 0 ? gap / 2 : min(0, max(start, gap))
        }
        rect.origin.x = edge(rect.minX, rect.width, canvas.width)
        rect.origin.y = edge(rect.minY, rect.height, canvas.height)
    }
}

struct RecentDevice: Codable, Equatable, Identifiable {
    let server: String
    let code: String
    let name: String
    let os: String

    struct ID: Hashable {
        let server, code: String
    }
    var id: ID { ID(server: server, code: code) }
    var formattedCode: String {
        [code.prefix(3), code.dropFirst(3).prefix(3), code.suffix(3)].joined(separator: " ")
    }

    init(form: ConnectionForm, name: String?, os: String?) {
        server = form.endpoint
        code = form.code
        let cleaned = (name ?? "").components(separatedBy: .controlCharacters).joined()
        self.name = String(cleaned.trimmingCharacters(in: .whitespacesAndNewlines).prefix(128))
        self.os = (os == "Mac" || os == "MacOs" || os == "macOS") ? "macOS" : (os == "Windows" || os == "Linux" || os == "Android" ? os ?? "" : "")
    }
}

struct DeviceHistory {
    private(set) var devices: [RecentDevice] = []

    init(data: Data? = nil) {
        guard let data, let saved = try? JSONDecoder().decode([RecentDevice].self, from: data) else { return }
        for item in saved.prefix(8).reversed() { record(item) }
    }

    var data: Data? { try? JSONEncoder().encode(devices) }

    mutating func record(_ device: RecentDevice) {
        guard device.code.count == 9, device.code.allSatisfy({ $0.isASCII && $0.isNumber }) else { return }
        remove(device)
        devices.insert(device, at: 0)
        if devices.count > 8 { devices.removeLast() }
    }

    mutating func remove(_ device: RecentDevice) {
        devices.removeAll { $0.id == device.id }
    }
}

/// These shortcuts operate entirely on the remote desktop, including its own clipboard.
enum RemoteShortcut: String, CaseIterable {
    case copy = "C"
    case paste = "V"

    func label(mac: Bool) -> String { (mac ? "⌘" : "Ctrl+") + rawValue }

    /// USB HID keyboard usages. Even a failed key event must not leave the modifier held down.
    func send(mac: Bool, emit: (UInt16, Bool) -> Bool) -> Bool {
        let modifier: UInt16 = mac ? 0xE3 : 0xE0
        let key: UInt16 = self == .copy ? 0x06 : 0x19
        guard emit(modifier, true) else { return false }
        let pressed = emit(key, true)
        let released = !pressed || emit(key, false)
        let unlocked = emit(modifier, false)
        return pressed && released && unlocked
    }
}

extension DesktopGeometry {
    func accepts(_ point: CGPoint, excluding overlay: CGRect = .zero) -> Bool {
        rect.contains(point) && CGRect(origin: .zero, size: canvas).contains(point)
            && !overlay.contains(point)
    }
}

/// An out-of-bounds finger invalidates the whole gesture, including a pending
/// two-finger click. Never turn the remaining finger into a new tap.
struct DesktopTouches<ID: Hashable> {
    enum Route { case ignore, send, cancel }
    private var fingers = Set<ID>()
    private var blocked = false
    var active: Bool { !blocked && !fingers.isEmpty }

    mutating func cancel() -> Route {
        guard active else { return .ignore }
        blocked = true
        return .cancel
    }

    mutating func route(_ ids: [ID], phase: Int32, inside: Bool) -> Route {
        let wasActive = active
        if phase == 0 { fingers.formUnion(ids) }
        guard !fingers.isDisjoint(with: ids) else { return .ignore }
        defer {
            if phase >= 2 { fingers.subtract(ids) }
            if fingers.isEmpty { blocked = false }
        }
        if phase == 3 || !inside {
            blocked = true
            return wasActive ? .cancel : .ignore
        }
        return blocked ? .ignore : .send
    }
}
