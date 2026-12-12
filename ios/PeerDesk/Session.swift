import SwiftUI
import UIKit

private struct SessionEvent: Decodable {
    let type: String
    let name: String?
    let os: String?
    let text: String?
    let route: String?
    let rtt_ms: Int?
    let fps: Int?
    let attempt: Int?
    let ok: Bool?
}

struct GestureChange: Decodable {
    let type: String
    let factor, cx, cy, dx, dy: CGFloat?
}

@MainActor
final class Session: ObservableObject {
    @Published var form = ConnectionForm()
    @Published private(set) var video: PDVideo?
    @Published private(set) var name = "PeerDesk"
    @Published private(set) var metrics = ""
    @Published private(set) var notice = ""
    @Published private(set) var connected = false
    @Published private(set) var mac = false
    @Published var typing = false
    @Published private(set) var history = DeviceHistory(data: UserDefaults.standard.data(forKey: "recent"))
    private var handle: OpaquePointer?
    private var timer: Timer?
    private var route = ""
    private let decoder = JSONDecoder()

    init() {
        form.server = UserDefaults.standard.string(forKey: "server") ?? ""
        form.code = UserDefaults.standard.string(forKey: "code") ?? ""
    }

    func select(_ device: RecentDevice) {
        guard handle == nil else { return }
        form.server = device.server
        form.code = device.code
        notice = ""
    }

    func remove(_ device: RecentDevice) {
        guard handle == nil else { return }
        history.remove(device)
        let defaults = UserDefaults.standard
        defaults.set(history.data, forKey: "recent")
        if form.code == device.code && form.endpoint == device.server { form.code = "" }
        if defaults.string(forKey: "code") == device.code && defaults.string(forKey: "server") == device.server {
            defaults.removeObject(forKey: "code")
            defaults.removeObject(forKey: "server")
        }
    }

    private func authenticated(_ event: SessionEvent) {
        mac = event.os == "Mac" || event.os == "MacOs"
        connected = true
        metrics = route
        let target = RecentDevice(form: form, name: event.name, os: event.os)
        name = target.name.isEmpty ? target.formattedCode : target.name
        history.record(target)
        let defaults = UserDefaults.standard
        defaults.set(history.data, forKey: "recent")
        defaults.set(target.server, forKey: "server")
        defaults.set(target.code, forKey: "code")
    }

    func start() {
        guard form.ready, handle == nil else { return }
        let storage: URL
        do {
            storage = try FileManager.default.url(for: .applicationSupportDirectory,
                in: .userDomainMask, appropriateFor: nil, create: true)
        } catch {
            notice = error.localizedDescription
            return
        }
        let output = PDVideo()
        guard let h = PDConnect(output, storage.path, form.endpoint, form.code, form.password) else {
            notice = String(localized: "Check the device code and password.")
            return
        }
        handle = h
        notice = ""
        route = ""
        name = RecentDevice(form: form, name: nil, os: nil).formattedCode
        metrics = String(localized: "Connecting…")
        video = output
        let poller = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.poll() }
        }
        timer = poller
        RunLoop.main.add(poller, forMode: .common)
    }

    func stop(_ message: String = "") {
        guard let old = handle else { return }
        handle = nil
        timer?.invalidate()
        timer = nil
        typing = false
        connected = false
        video = nil
        notice = message
        pd_stop(old)
    }

    private func read<T: Decodable>(_ message: UnsafeMutablePointer<CChar>?, as: T.Type) -> T? {
        guard let message else { return nil }
        defer { pd_free_string(message) }
        return try? decoder.decode(T.self, from: Data(bytes: message, count: strlen(message)))
    }

    private func poll() {
        for _ in 0..<16 {
            guard let handle, let event = read(pd_poll(handle), as: SessionEvent.self) else { return }
            switch event.type {
            case "connected":
                switch event.route {
                case "Direct": route = String(localized: "Direct")
                case "Relay": route = String(localized: "Relay")
                default: route = "PeerDesk"
                }
                if !connected { metrics = String(localized: "Verifying access…") }
                notice = ""
            case "peer":
                authenticated(event)
            case "quality":
                if connected { metrics = "\(route)  ·  \(event.rtt_ms ?? 0) ms  ·  \(event.fps ?? 0) fps" }
            case "reconnecting":
                connected = false
                typing = false
                metrics = String(localized: "Reconnecting…") + " \(event.attempt ?? 1)"
            case "notice":
                notice = event.text ?? ""
            case "ended":
                stop(event.ok == true ? "" : event.text ?? String(localized: "Session ended"))
                return
            default: break
            }
        }
    }

    func setView(_ rect: CGRect, scale: CGFloat) {
        guard let handle, !rect.isEmpty else { return }
        pd_view(handle, Float(rect.minX), Float(rect.minY), Float(rect.width), Float(rect.height),
                UInt16(clamping: Int((rect.width * scale).rounded())),
                UInt16(clamping: Int((rect.height * scale).rounded())))
    }

    func touch(_ phase: Int32, _ points: [PDFinger], time: TimeInterval) -> [GestureChange] {
        guard connected, let handle else { return [] }
        return points.withUnsafeBufferPointer { buffer in
            let json = pd_touch(handle, phase, buffer.baseAddress, buffer.count, UInt64(max(0, time) * 1000))
            return read(json, as: [GestureChange].self) ?? []
        }
    }

    func type(_ text: String) {
        guard connected, let handle else { return }
        if text == "\n" {
            press(0x28)
            return
        }
        for packet in text.inputPackets {
            if packet.utf8.contains(0) || !pd_text(handle, packet) {
                notice = String(localized: "Input interrupted. Please retry.")
                break
            }
        }
    }

    func shortcut(_ action: RemoteShortcut) {
        guard connected, let handle else { return }
        let sent = action.send(mac: mac) { code, down in pd_key(handle, code, down) }
        if !sent { stop(String(localized: "Input interrupted. Please retry.")) }
    }

    func press(_ key: UInt16) {
        guard connected, let handle, pd_key(handle, key, true) else { return }
        if !pd_key(handle, key, false) {
            stop(String(localized: "Input interrupted. Please retry."))
        }
    }
}
