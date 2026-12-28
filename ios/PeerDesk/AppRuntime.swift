import Foundation

enum AppRuntime {
    #if DEBUG && targetEnvironment(simulator)
    static let offline = ProcessInfo.processInfo.environment["PEERDESK_OFFLINE_UI"] == "1"
    static let defaults = offline ? OfflinePeer.makeDefaults() : UserDefaults.standard
    #else
    static let offline = false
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
/// Private to an explicitly opted-in simulator process. No shared defaults,
/// Keychain items, account restoration, network or external URLs in this mode.
enum OfflinePeer {
    static let code = "000000001"

    static func preview(_ flag: String) -> Bool {
        AppRuntime.offline && ProcessInfo.processInfo.environment["PEERDESK_PREVIEW_" + flag] == "1"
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
        func write(_ value: String?, for target: PasswordTarget) throws { values[target] = value }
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
