import Foundation

enum AppRuntime {
    #if DEBUG && targetEnvironment(simulator)
    static let offline = ProcessInfo.processInfo.environment["PEERDESK_OFFLINE_UI"] == "1"
    static var previewHome: Bool { offline && !OfflinePeer.preview("SMS") }
    static let defaults = offline ? OfflinePeer.makeDefaults() : UserDefaults.standard
    #else
    static let offline = false
    static let previewHome = false
    static let defaults = UserDefaults.standard
    #endif

    @MainActor
    static func makeSession() -> Session {
        #if DEBUG && targetEnvironment(simulator)
        if offline {
            return Session(defaults: defaults, passwords: OfflinePeer.Passwords())
        }
        #endif
        return Session()
    }
}

#if DEBUG && targetEnvironment(simulator)
import UIKit

/// Private to an explicitly opted-in simulator process. No shared defaults,
/// Keychain items, account restoration, network or external URLs in this mode.
enum OfflinePeer {
    static let code = "000000001"

    static func preview(_ flag: String) -> Bool {
        AppRuntime.offline && ProcessInfo.processInfo.environment["PEERDESK_PREVIEW_" + flag] == "1"
    }

    /// A simulator-only image fixture. Never calls the API or accepts a login.
    @MainActor
    static func smsReply(_ request: SMSRequest) throws -> SMSReply {
        guard preview("SMS") else { throw AccountError.invalid }
        let answer = request.body["captcha_answer"] as? String
        if answer == "12345" { return .sent(SMSChallenge(challenge: "fixture-only")) }
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 190, height: 64), format: format)
        let png = renderer.pngData { context in
            UIColor.white.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 190, height: 64))
            ("1 2 3 4 5" as NSString).draw(at: CGPoint(x: 18, y: 9),
                withAttributes: [.font: UIFont.boldSystemFont(ofSize: 34), .foregroundColor: UIColor.systemBlue])
        }
        return .image(VerificationImage(id: UUID().uuidString, png: png, incorrect: answer != nil, expiresIn: 120))
    }

    static func makeDefaults() -> UserDefaults {
        let suite = "cn.peerdesk.remote.offline-ui"
        guard let defaults = UserDefaults(suiteName: suite) else { fatalError("Missing UI test suite") }
        defaults.removePersistentDomain(forName: suite)
        var book = DeviceBook()
        book.save(BookEntry(code: code, name: "Studio", favorite: true)!)
        book.save(BookEntry(code: "000000002", name: "Lab Desktop · Test workspace", favorite: false)!)
        defaults.set(try! JSONEncoder().encode(book), forKey: "localBook")
        var recent = DeviceHistory()
        for (digits, name, os) in [("000000003", "Build host", "Linux"),
                                    ("000000002", "Lab Desktop", "macOS"),
                                    (code, "Studio", "Windows")] {
            var form = ConnectionForm()
            form.code = digits
            recent.record(RecentDevice(form: form, name: name, os: os))
        }
        defaults.set(recent.data, forKey: "recent")
        defaults.set(code, forKey: "code")
        defaults.set("light", forKey: "appearance")
        if !preview("PRIVACY") { defaults.set(PrivacyChoice.accepted.rawValue, forKey: PrivacyChoice.key) }
        return defaults
    }

    final class Passwords: DevicePasswords {
        private var values = [PasswordTarget: String]()

        init() {
            var form = ConnectionForm()
            form.code = OfflinePeer.code
            if let target = PasswordTarget(owner: nil, form: form) {
                values[target] = "fixture-only"
            }
        }

        func read(_ target: PasswordTarget) throws -> String? { values[target] }
        func deleteLegacy(_ target: PasswordTarget) throws { values[target] = nil }
        func clear(owner: String?) throws { values = values.filter { $0.key.owner != owner } }
    }

    static func response(to op: String, argument: String = "") -> ToolEvent? {
        switch op {
        case "places":
            return .places([RemotePlace(label: "Documents", path: "/fixture")])
        case "list":
            var entries = [RemoteEntry(name: "Empty", dir: true, size: 0),
                           RemoteEntry(name: "sample.txt", dir: false, size: 1024, modified: 1_789_434_166)]
            if preview("TRANSFERS") {
                entries.append(RemoteEntry(name: "archive.zip", dir: false, size: 100, modified: 1_680_100_000))
                entries.append(RemoteEntry(name: "video.mov", dir: false, size: 80_000_000))
            }
            return .listing(argument, argument == "/fixture" ? entries : [], false)
        case "cancel" where preview("BUSY_TRANSFER"):
            return .error(String(localized: "Transfer cancelled."))
        case "input":
            // An allowlisted reply, never a shell and never an echo of private input.
            let text: String
            switch argument {
            case "echo mobile\r": text = "mobile"
            case "exit\r": return .ended("")
            case "\t": text = "tab-only"
            case "\u{03}": text = "^C"
            default: text = "$"
            }
            return .screen(TerminalFrame(text: text, cols: 40, rows: 10, cursorRow: text == "$" ? 0 : 1,
                                         cursorCol: text == "$" ? 2 : 0, cursorVisible: true))
        default: return nil
        }
    }
}
#endif
