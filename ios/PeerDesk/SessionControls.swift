import Foundation

enum SessionEvent: Decodable {
    case connected(String?)
    case peer(String?, String?)
    case quality(Int, Int)
    case reconnecting(Int)
    case viewOnly(Bool)
    case notice(String)
    case ended(Bool, String?)
    case unknown

    private enum Key: String, CodingKey {
        case type, name, os, text, route, rtt_ms, fps, attempt, ok, restricted
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Key.self)
        switch try fields.decode(String.self, forKey: .type) {
        case "connected":
            self = .connected(try fields.decodeIfPresent(String.self, forKey: .route))
        case "peer":
            self = .peer(try fields.decodeIfPresent(String.self, forKey: .name),
                         try fields.decodeIfPresent(String.self, forKey: .os))
        case "quality":
            self = .quality(try fields.decodeIfPresent(Int.self, forKey: .rtt_ms) ?? 0,
                            try fields.decodeIfPresent(Int.self, forKey: .fps) ?? 0)
        case "reconnecting":
            self = .reconnecting(try fields.decodeIfPresent(Int.self, forKey: .attempt) ?? 1)
        case "view_only":
            self = .viewOnly(try fields.decode(Bool.self, forKey: .restricted))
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

enum RemoteAccess {
    case pending, control, viewOnly, restricted
}

struct DisconnectPrompt {
    private let inputID: UUID
    let device: String?

    init(controls: SessionControls, name: String) {
        inputID = controls.inputID
        let line = name.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
        let short = line.count > 32 ? line.prefix(20) + "…" + line.suffix(11) : Substring(line)
        device = short.isEmpty ? nil : String(short)
    }

    // 同一次轮询可能完成重连，旧弹窗不能断开新连接。键盘和布局变化不影响确认。
    func isCurrent(in controls: SessionControls) -> Bool {
        controls.authenticated && controls.inputID == inputID
    }
}

struct SessionControls {
    private(set) var authenticated = false
    private var restricted: Bool?
    private var localViewOnly = false
    private(set) var inputID = UUID()
    private(set) var typing = false

    var access: RemoteAccess {
        guard authenticated, let restricted else { return .pending }
        if restricted { return .restricted }
        return localViewOnly ? .viewOnly : .control
    }

    mutating func receive(_ event: SessionEvent) {
        switch event {
        case .connected, .reconnecting:
            // 换路也要等待新连接的权限确认。
            authenticated = false
            restricted = nil
            resetInput()
        case .viewOnly(let required):
            if restricted != required {
                restricted = required
                resetInput()
            }
        case .peer: authenticated = true
        case .ended: self = Self()
        case .quality, .notice, .unknown: break
        }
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
        guard authenticated, restricted == false else { return false }
        if enabled == localViewOnly { return true }
        guard send(enabled) else { return false }
        localViewOnly = enabled
        resetInput()
        return true
    }
}
