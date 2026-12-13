import Foundation

enum SessionEvent: Decodable {
    case connected(String?, generation: Int64? = nil)
    case monitors(MonitorList)
    case peer(String?, String?, displayKey: DisplayKey? = nil)
    case quality(Int, Int)
    case reconnecting(Int)
    case display(DisplayAvailability)
    case viewOnly(Bool)
    case notice(String)
    case ended(Bool, String?)
    case unknown

    private enum Key: String, CodingKey {
        case type, name, os, text, route, rtt_ms, fps, attempt, ok, restricted, generation, display_key
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Key.self)
        switch try fields.decode(String.self, forKey: .type) {
        case "connected":
            self = .connected(try fields.decodeIfPresent(String.self, forKey: .route),
                              generation: try fields.decodeIfPresent(Int64.self, forKey: .generation))
        case "monitors":
            self = .monitors(try MonitorList(from: decoder))
        case "peer":
            self = .peer(try fields.decodeIfPresent(String.self, forKey: .name),
                         try fields.decodeIfPresent(String.self, forKey: .os),
                         displayKey: (try? fields.decode(String.self, forKey: .display_key)).flatMap(DisplayKey.init))
        case "quality":
            self = .quality(try fields.decodeIfPresent(Int.self, forKey: .rtt_ms) ?? 0,
                            try fields.decodeIfPresent(Int.self, forKey: .fps) ?? 0)
        case "reconnecting":
            self = .reconnecting(try fields.decodeIfPresent(Int.self, forKey: .attempt) ?? 1)
        case "view_only":
            self = .viewOnly(try fields.decode(Bool.self, forKey: .restricted))
        case "display":
            // 此处 fps 是能力位，quality 中的同名字段才是实际帧率。
            self = .display(try DisplayAvailability(from: decoder))
        case "notice":
            self = .notice(try fields.decodeIfPresent(String.self, forKey: .text) ?? "")
        case "ended":
            self = .ended(try fields.decodeIfPresent(Bool.self, forKey: .ok) ?? false,
                          try fields.decodeIfPresent(String.self, forKey: .text))
        default:
            self = .unknown
        }
    }
}

struct MonitorList: Decodable {
    struct Screen: Decodable {
        let x, y: Int32
        let width, height: UInt32
    }

    let generation: Int64
    let active: Int
    let screens: [Screen]

    private enum Key: CodingKey { case generation, active, screens }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Key.self)
        generation = try fields.decode(Int64.self, forKey: .generation)
        active = try fields.decode(Int.self, forKey: .active)
        screens = try fields.decode([Screen].self, forKey: .screens)
        guard generation > 0, (2...16).contains(screens.count), screens.indices.contains(active),
              screens.allSatisfy({ $0.width > 0 && $0.height > 0 }) else {
            throw DecodingError.dataCorruptedError(forKey: .screens, in: fields, debugDescription: "无效的显示器列表")
        }
    }
}

struct DisplayAvailability: Decodable, Equatable {
    let fps, picture, resolution: Bool
    static let none = Self(fps: false, picture: false, resolution: false)
}

enum FrameRate: Int32, CaseIterable, Codable {
    case auto = 0, fps30 = 30, fps60 = 60, fps144 = 144, fps240 = 240, fps360 = 360
}

enum StreamResolution: Int32, CaseIterable, Codable {
    case auto = 0, native = 1, p720 = 720, p1080 = 1080, p1440 = 1440, p2160 = 2160
}

enum PictureQuality: Int32, CaseIterable, Codable {
    case auto = 0, smooth, hd, ultra, original
}

enum PictureMode: Int32, CaseIterable, Codable {
    case everyday = 0, design = 16
}

enum DisplayChange {
    case frameRate(FrameRate)
    case resolution(StreamResolution)
    case quality(PictureQuality)
    case mode(PictureMode)
}

enum RemoteAccess {
    case pending, control, viewOnly, restricted
}

enum SessionPhase: Equatable {
    case connecting, reconnecting(Int), switching, verifying, waitingForFrame, ready
}

struct SessionControls {
    private var verified = false
    private(set) var generation: Int64?
    private var offered: MonitorList?
    private var latestGeneration: Int64 = 0
    private(set) var switching = false
    private(set) var phase = SessionPhase.connecting
    var ready: Bool { phase == .ready }
    var monitors: MonitorList? { access == .pending ? nil : offered }
    private var restricted: Bool?
    private var localViewOnly = false
    private(set) var inputID = UUID()
    private(set) var typing = false

    // 新连接的首帧可能早于主线程轮询。此刻旧授权不能用于新图层。
    func canPresent(_ streamID: Int64?) -> Bool {
        ready && streamID == generation
    }

    var access: RemoteAccess {
        guard ready, let restricted else { return .pending }
        if restricted { return .restricted }
        return localViewOnly ? .viewOnly : .control
    }

    private var advertised = DisplayAvailability.none
    var available: DisplayAvailability { ready ? advertised : .none }
    private var display: PeerDisplay
    var frameRate: FrameRate { display.accepted.frameRate }
    var resolution: StreamResolution { display.accepted.resolution }
    var quality: PictureQuality { display.accepted.quality }
    var mode: PictureMode { display.accepted.mode }
    var remembersDisplay: Bool { ready && display.remembers }
    var restoreFailed: Bool { ready && display.restoreFailed }
    var canResetDisplay: Bool { display.canReset(available) }

    init(defaults: UserDefaults = .standard) {
        display = PeerDisplay(defaults: defaults)
    }

    mutating func receive(_ event: SessionEvent) {
        switch event {
        case .connected(_, let next):
            beginConnection(.verifying)
            if let next, next > latestGeneration {
                generation = next
                latestGeneration = next
            }
        case .reconnecting(let attempt): beginConnection(.reconnecting(attempt))
        case .monitors(let list):
            if list.generation == generation { offered = list }
        case .viewOnly(let required):
            if restricted != required {
                restricted = required
                resetInput()
                checkAccess()
            }
        case .peer(_, _, let key):
            guard phase == .verifying, generation != nil, !verified else { return }
            display.authenticate(key)
            verified = true
            checkAccess()
        case .display(let snapshot): advertised = snapshot
        case .ended: self = Self(defaults: display.defaults)
        case .quality, .notice, .unknown: break
        }
    }

    private mutating func checkAccess() {
        if phase == .verifying, generation != nil, verified, restricted != nil {
            phase = .waitingForFrame
        }
    }

    private mutating func beginConnection(_ next: SessionPhase) {
        phase = next
        generation = nil
        verified = false
        offered = nil
        advertised = .none
        display.beginConnection()
        restricted = nil
        resetInput()
    }

    mutating func selectMonitor(generation: Int64, index: Int, send: (Int64, Int32) -> Bool) -> Bool {
        guard let monitors, generation == monitors.generation, index != monitors.active,
              monitors.screens.indices.contains(index), send(generation, Int32(index)) else { return false }
        switching = true
        beginConnection(.switching)
        return true
    }

    /// 画布只报告已经挂载的图层。握手和首帧可以任意先后到达。
    mutating func activateFrame(_ id: Int64) {
        guard phase == .waitingForFrame, id == generation else { return }
        resetInput()
        phase = .ready
        switching = false
    }

    // 同一轮轮询可能包含断线和完整的新握手。即使最终权限相同，旧触点和按键也不能跨连接。
    private mutating func resetInput() {
        inputID = UUID()
        typing = false
    }

    mutating func setTyping(_ enabled: Bool) {
        typing = enabled && access == .control
    }

    func acceptsTouch(from id: UUID) -> Bool {
        id == inputID && access != .pending
    }

    func acceptsKey(from id: UUID) -> Bool {
        id == inputID && typing && access == .control
    }

    mutating func setViewOnly(_ enabled: Bool, send: (Bool) -> Bool) -> Bool {
        guard ready, restricted == false else { return false }
        if enabled == localViewOnly { return true }
        guard send(enabled) else { return false }
        localViewOnly = enabled
        resetInput()
        return true
    }

    mutating func restoreDisplay(retry: Bool = false, send: (Int32, Int32) -> Bool) {
        display.restore(available, retry: retry, send: send)
    }

    mutating func change(_ change: DisplayChange, send: (Int32, Int32) -> Bool) -> Bool {
        display.change(change, options: available, send: send)
    }

    mutating func resetDisplay(send: (Int32, Int32) -> Bool) -> Bool {
        guard canResetDisplay else { return false }
        return display.reset(available, send: send)
    }
}
