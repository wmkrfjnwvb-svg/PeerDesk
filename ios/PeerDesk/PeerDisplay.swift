import Foundation

/// 只接受核心在认证事件里给出的匿名摘要。名称、设备码和服务器地址都不参与索引。
struct DisplayKey: Equatable {
    fileprivate let storageName: String

    init?(_ value: String) {
        guard value.utf8.count == 64, value.utf8.allSatisfy({
            (48...57).contains($0) || (97...102).contains($0)
        }) else { return nil }
        storageName = "display.v1." + value
    }
}

private enum DisplayField: Int32, CaseIterable {
    case fps = 1, picture = 2, resolution = 3

    func supported(by options: DisplayAvailability) -> Bool {
        switch self {
        case .fps: options.fps
        case .picture: options.picture
        case .resolution: options.resolution
        }
    }
}

struct DisplayValues: Codable, Equatable {
    var frameRate = FrameRate.auto
    var quality = PictureQuality.auto
    var mode = PictureMode.everyday
    var resolution = StreamResolution.auto

    fileprivate mutating func edit(_ change: DisplayChange) -> DisplayField {
        switch change {
        case .frameRate(let value):
            frameRate = value
            return .fps
        case .quality(let value):
            quality = value
            return .picture
        case .mode(let value):
            mode = value
            return .picture
        case .resolution(let value):
            resolution = value
            return .resolution
        }
    }

    fileprivate func wireValue(_ field: DisplayField) -> Int32 {
        switch field {
        case .fps: frameRate.rawValue
        case .picture: mode.rawValue + quality.rawValue
        case .resolution: resolution.rawValue
        }
    }

    fileprivate mutating func copy(_ field: DisplayField, from source: DisplayValues) {
        switch field {
        case .fps: frameRate = source.frameRate
        case .picture: (quality, mode) = (source.quality, source.mode)
        case .resolution: resolution = source.resolution
        }
    }
}

/// 区分上次记住的选择和本次核心已接受的请求，避免旧端或请求失败覆盖未恢复的项。
struct PeerDisplay {
    let defaults: UserDefaults
    private var key: DisplayKey?
    private var saved = DisplayValues()
    private(set) var accepted = DisplayValues()
    private var attempted = Set<DisplayField>()
    private var failures = Set<DisplayField>()

    init(defaults: UserDefaults) { self.defaults = defaults }

    var remembers: Bool { key != nil }
    var restoreFailed: Bool { !failures.isEmpty }

    mutating func beginConnection() {
        attempted.removeAll()
        failures.removeAll()
    }

    mutating func authenticate(_ next: DisplayKey?) {
        guard next != key else { return }
        key = next
        accepted = DisplayValues()
        saved = next.flatMap { defaults.data(forKey: $0.storageName) }
            .flatMap { try? JSONDecoder().decode(DisplayValues.self, from: $0) } ?? DisplayValues()
    }

    private func persist() {
        guard let key else { return }
        if saved == DisplayValues() {
            defaults.removeObject(forKey: key.storageName)
        } else if let data = try? JSONEncoder().encode(saved) {
            defaults.set(data, forKey: key.storageName)
        }
    }

    /// 能力按项到达。同一会话重连后，之前成功的命令由 Rust 重发。
    mutating func restore(_ options: DisplayAvailability, retry: Bool, send: (Int32, Int32) -> Bool) {
        guard remembers else { return }
        if retry { attempted.subtract(failures) }
        for field in DisplayField.allCases where field.supported(by: options) {
            guard attempted.insert(field).inserted, saved.wireValue(field) != accepted.wireValue(field) else { continue }
            if send(field.rawValue, saved.wireValue(field)) {
                accepted.copy(field, from: saved)
                failures.remove(field)
            } else {
                failures.insert(field)
            }
        }
    }

    mutating func change(_ change: DisplayChange, options: DisplayAvailability, send: (Int32, Int32) -> Bool) -> Bool {
        var next = accepted
        let field = next.edit(change)
        guard field.supported(by: options), send(field.rawValue, next.wireValue(field)) else { return false }
        accepted = next
        saved.copy(field, from: next)
        failures.remove(field)
        persist()
        return true
    }

    func canReset(_ options: DisplayAvailability) -> Bool {
        DisplayField.allCases.contains { $0.supported(by: options) && saved.wireValue($0) != 0 }
    }

    mutating func reset(_ options: DisplayAvailability, send: (Int32, Int32) -> Bool) -> Bool {
        let automatic = DisplayValues()
        var ok = true
        for field in DisplayField.allCases where field.supported(by: options) && saved.wireValue(field) != 0 {
            guard send(field.rawValue, automatic.wireValue(field)) else {
                ok = false
                continue
            }
            saved.copy(field, from: automatic)
            accepted.copy(field, from: automatic)
            failures.remove(field)
        }
        persist()
        return ok
    }
}
