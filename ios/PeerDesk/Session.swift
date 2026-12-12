import SwiftUI
import UIKit

private struct SessionEvent: Decodable {
    let type: String
    let name: String?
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
    @Published var typing = false
    private var handle: OpaquePointer?
    private var timer: Timer?
    private var route = ""
    private let decoder = JSONDecoder()

    init() {
        form.server = UserDefaults.standard.string(forKey: "server") ?? ""
        form.code = UserDefaults.standard.string(forKey: "code") ?? ""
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
        UserDefaults.standard.set(form.endpoint, forKey: "server")
        UserDefaults.standard.set(form.code, forKey: "code")
        notice = ""
        route = ""
        name = "PeerDesk"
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
                connected = true
                route = event.route ?? ""
                metrics = route
                notice = ""
            case "peer":
                if let label = event.name, !label.isEmpty { name = label }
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

    func press(_ key: UInt16) {
        guard connected, let handle, pd_key(handle, key, true) else { return }
        if !pd_key(handle, key, false) {
            stop(String(localized: "Input interrupted. Please retry."))
        }
    }
}
