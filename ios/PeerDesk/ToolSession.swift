import Foundation
import SwiftUI

extension ToolFiles {
    private static let prefix = "peerdesk-transfer-"

    /// Called once on app launch, before opening any tool. Only reclaim our own UUID folders.
    static func discardStaleTransfers(in root: URL) {
        let keys: Set<URLResourceKey> = [.isDirectoryKey, .isSymbolicLinkKey]
        guard let urls = try? FileManager.default.contentsOfDirectory(at: root,
            includingPropertiesForKeys: Array(keys)) else { return }
        for url in urls where url.lastPathComponent.hasPrefix(prefix) {
            let suffix = url.lastPathComponent.dropFirst(prefix.count)
            guard UUID(uuidString: String(suffix)) != nil,
                  let values = try? url.resourceValues(forKeys: keys),
                  values.isDirectory == true, values.isSymbolicLink != true else { continue }
            try? FileManager.default.removeItem(at: url)
        }
    }

    static func temporaryDirectory() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent(prefix + UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700,
                                                             .protectionKey: FileProtectionType.complete])
        return dir
    }

    /// The document presenter is the only place where the app needs a security scope.
    /// Coordinate provider-backed files off the UI thread. Never import a directory or a link.
    static func stage(_ selected: URL, in dir: URL, name: String) throws -> URL {
        guard selected.isFileURL, valid(name) else { throw CocoaError(.fileReadInvalidFileName) }
        let scoped = selected.startAccessingSecurityScopedResource()
        defer { if scoped { selected.stopAccessingSecurityScopedResource() } }
        let target = dir.appendingPathComponent(name, isDirectory: false)
        var coordination: NSError?
        var result: Result<Void, Error>?
        NSFileCoordinator(filePresenter: nil).coordinate(readingItemAt: selected, options: .withoutChanges, error: &coordination) { source in
            result = Result {
                try regularFile(source)
                try FileManager.default.copyItem(at: source, to: target)
                try regularFile(target)
            }
        }
        if let coordination { throw coordination }
        guard let result else { throw CocoaError(.fileReadUnknown) }
        try result.get()
        return target
    }

    static func exportURL(_ path: String, name: String, in dir: URL) throws -> URL {
        guard path.hasPrefix("/"), !path.utf8.contains(0), valid(name) else { throw CocoaError(.fileReadNoPermission) }
        let requested = URL(fileURLWithPath: path)
        try regularFile(requested)
        let file = requested.resolvingSymlinksInPath().standardizedFileURL
        let expected = dir.resolvingSymlinksInPath().standardizedFileURL.appendingPathComponent(name)
        guard file.path == expected.path else { throw CocoaError(.fileReadNoPermission) }
        let attributes = try FileManager.default.attributesOfItem(atPath: file.path)
        guard (attributes[.referenceCount] as? NSNumber)?.intValue == 1 else {
            throw CocoaError(.fileReadNoPermission)
        }
        return file
    }

    private static func regularFile(_ url: URL) throws {
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
        guard values.isRegularFile == true, values.isSymbolicLink != true else { throw CocoaError(.fileReadUnsupportedScheme) }
    }

    static func size(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
    }
}

// Keep only successful transfers in the running app. Never expose temporary URLs.
struct TransferRecord: Identifiable {
    let id = UUID()
    let name: String
    let device: String
    let upload: Bool
    let date = Date()
    var document: URL? = nil

    func matches(_ url: URL) -> Bool {
        guard let document, document.isFileURL, url.isFileURL else { return false }
        return document.standardizedFileURL.path == url.standardizedFileURL.path
    }
}

struct ToolTransfer: Identifiable {
    enum Phase { case preparing, sending, receiving, cancelling, saving }
    let id = UUID()
    let folder: URL
    let name: String
    var phase: Phase
    var done: UInt64 = 0
    var total: UInt64 = 0
    var uploadSource: URL? = nil
}

struct Download: Identifiable {
    let id = UUID()
    let file: URL
}

@MainActor
final class ToolSession: ObservableObject {
    let action: DeviceAction
    let device: String
    private(set) var fingerprint = ""
    var onReady: (() -> Void)?
    var onCompleted: ((TransferRecord) -> Void)?
    @Published private(set) var ready = false
    @Published private(set) var ended = false
    @Published private(set) var message = ""
    @Published private(set) var places = [RemotePlace]()
    @Published private(set) var trail = [String]()
    @Published private(set) var entries = [RemoteEntry]()
    @Published private(set) var order = RemoteEntry.Order.name
    @Published private(set) var truncated = false
    @Published private(set) var loading = true
    @Published private(set) var transfer: ToolTransfer?
    @Published var export: Download?
    @Published private(set) var screen: TerminalFrame?
    var folder: String? { trail.last }
    var canBrowse: Bool { ready && !loading && transfer == nil }
    // The transport can be ready before the host has opened its shell.
    var canType: Bool { action == .terminal && ready && !ended && screen != nil }
    private var pendingTrail: [String]?
    private var creatingIn: String?
    private var handle: OpaquePointer?
    /// Obtains a new same-account ticket, or "" when that is not possible.
    var renewGrant: (() async -> String)?
    private var timer: Timer?
    private let decoder = JSONDecoder()
    private var lastSize: TerminalGrid?

    #if DEBUG && targetEnvironment(simulator)
    private var failNextAction = false

    init(offline form: ConnectionForm, action: DeviceAction, onReady: @escaping () -> Void) {
        self.action = action
        device = RecentDevice(form: form, name: nil, os: nil).formattedCode
        self.onReady = onReady
        failNextAction = OfflinePeer.preview("FAIL_ONCE")
        receive(.ready)
        if action == .terminal && OfflinePeer.preview("OPENING") { return }
        if let first = OfflinePeer.response(to: action == .terminal ? "input" : "places") {
            receive(first)
        }
        if action == .files && OfflinePeer.preview("BUSY_TRANSFER") {
            // Display-only fixture. No staging folder, download or export is opened.
            transfer = ToolTransfer(folder: URL(fileURLWithPath: "/fixture", isDirectory: true),
                                    name: "Quarterly report · 设备清单 · final revision.pdf",
                                    phase: .receiving, done: 393_216, total: 1_048_576)
        }
    }
    #endif

    init?(storage: URL, form: ConnectionForm, action: DeviceAction, relay: String = "", pin: String = "") {
        guard action != .desktop, form.ready,
              let handle = pd_tool_start(storage.path, form.endpoint, form.code, form.password, relay, pin, action == .terminal)
        else { return nil }
        self.handle = handle
        self.action = action
        device = RecentDevice(form: form, name: nil, os: nil).formattedCode
        let timer = Timer(timeInterval: action == .terminal ? 0.05 : 0.1, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.poll() }
        }
        self.timer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    func close() { finish(keepLastFrame: false) }

    private func finish(keepLastFrame: Bool) {
        timer?.invalidate()
        timer = nil
        if let old = handle {
            handle = nil
            pd_tool_stop(old)
        }
        onReady = nil
        if !keepLastFrame { screen = nil }
        entries = []
        places = []
        trail = []
        pendingTrail = nil
        creatingIn = nil
        ready = false
        loading = false
        ended = true
        cleanTransfer()
    }

    private func poll() {
        for _ in 0..<32 {
            guard let handle, let string = pd_tool_poll(handle) else { return }
            defer { pd_free_string(string) }
            do {
                let event = try decoder.decode(ToolEvent.self, from: Data(bytes: string, count: strlen(string)))
                receive(event)
            } catch {
                message = String(localized: "Couldn’t read the remote response.")
                close()
                return
            }
        }
    }

    private func receive(_ event: ToolEvent) {
        switch event {
        case .verified(let pin):
            fingerprint = pin
            receive(.ready)
        case .ready:
            ready = true
            onReady?()
            onReady = nil
            loading = action == .files
        case .places(let values):
            places = values
            trail = []
            pendingTrail = nil
            entries = []
            loading = false
            truncated = false
        case .listing(let path, let items, let more):
            var next = pendingTrail ?? trail
            if next.isEmpty { next.append(path) } else { next[next.count - 1] = path }
            trail = next
            pendingTrail = nil
            entries = order.sorted(items)
            truncated = more
            loading = false
        case .progress(let done, let total):
            transfer?.done = done
            transfer?.total = total
        case .uploaded(let name):
            guard let job = transfer, job.phase == .sending || job.phase == .cancelling else { return }
            onCompleted?(TransferRecord(name: name, device: device, upload: true, document: job.uploadSource))
            cleanTransfer()
            refresh()
            message = String(localized: "Uploaded") + " · " + name
        case .downloaded(let name, let path):
            guard let job = transfer else { return }
            if job.phase == .cancelling {
                cleanTransfer()
                message = String(localized: "Transfer cancelled.")
                return
            }
            guard job.phase == .receiving, name == job.name,
                  let local = try? ToolFiles.exportURL(path, name: name, in: job.folder)
            else {
                failTransfer(String(localized: "Couldn’t open the downloaded file."))
                return
            }
            transfer?.phase = .saving
            export = Download(file: local)
        case .screen(let frame):
            screen = frame
        case .created(let name):
            guard let target = creatingIn else { return }
            creatingIn = nil
            loading = false
            guard target == folder else { return }
            refresh()
            if loading { message = String(localized: "Folder created") + " · " + name }
        case .error(let reason):
            creatingIn = nil
            pendingTrail = nil
            loading = false
            failTransfer(reason.isEmpty ? String(localized: "Couldn’t complete this action.") : reason)
        case .ended(let reason):
            message = reason.isEmpty ? String(localized: "Session ended") : reason
            // The worker publishes its final screen just before process exit.
            // Release the connection now and retain only this read-only frame
            // while the page is open. Explicit close, lock and background clear it.
            let hasOutput = screen?.text.contains { !$0.isWhitespace } == true
            finish(keepLastFrame: canType && hasOutput)
        case .credentialNeeded:
            guard let old = handle else { return }
            guard let renewGrant else { pd_tool_credential(old, ""); return }
            Task { [weak self] in
                let ticket = await renewGrant()
                // The tool may have closed meanwhile; never touch a released handle.
                guard let self, self.handle == old else { return }
                pd_tool_credential(old, ticket)
            }
        case .unknown: break
        }
    }

    @discardableResult
    private func send(_ op: String, _ a: String = "", _ b: String = "", _ c: String = "") -> Bool {
        #if DEBUG && targetEnvironment(simulator)
        if AppRuntime.offline {
            guard ready else { return false }
            if op == "resize" { return true }
            if failNextAction && (op == "list" || op == "input") {
                failNextAction = false
                message = String(localized: "Couldn’t send the request. Try again.")
                return false
            }
            message = ""
            guard let event = OfflinePeer.response(to: op, argument: a) else { return false }
            // As with polling, deliver only after browse() has registered the pending path.
            Task { [weak self] in
                guard let self, self.ready else { return }
                self.receive(event)
            }
            return true
        }
        #endif
        guard ready, let handle, ![a,b,c].contains(where: { $0.utf8.contains(0) }),
              pd_tool_send(handle, op, a, b, c) else {
            message = String(localized: "Couldn’t send the request. Try again.")
            return false
        }
        // Resizing the grid must not dismiss an error from the last user action.
        if op != "resize" { message = "" }
        return true
    }

    func enter(_ path: String) {
        guard !path.isEmpty else { return }
        browse(trail + [path])
    }

    func openPlace(_ place: RemotePlace) {
        guard places.contains(where: { $0.path == place.path }), !place.path.isEmpty else { return }
        browse([place.path])
    }

    func back() { returnTo(depth: trail.count - 1) }

    // Only revisit locations already opened in the current session. No local
    // path parsing or construction of a parent on the remote filesystem.
    func returnTo(depth: Int) {
        guard trail.indices.contains(depth) else { return }
        browse(Array(trail.prefix(depth)))
    }

    func sort(by next: RemoteEntry.Order) {
        guard next != order else { return }
        order = next
        entries = next.sorted(entries)
    }

    func refresh() { browse(trail) }

    func createFolder(_ name: String, in path: String) {
        guard !AppRuntime.offline, canBrowse, folder == path,
              ToolFiles.validFolderName(name, in: entries) else { return }
        if send("mkdir", path, name) {
            creatingIn = path
            loading = true
        }
    }

    private func browse(_ target: [String]) {
        guard canBrowse else { return }
        let sent = target.last.map { send("list", $0) } ?? send("places")
        if sent {
            pendingTrail = target
            loading = true
        }
    }

    func dismissNotice() {
        if ready && !ended { message = "" }
    }

    func pickerFailed() { message = String(localized: "Couldn’t open the selected file.") }

    func upload(_ selected: URL) {
        guard !AppRuntime.offline, canBrowse, let folder else { return }
        let name = selected.lastPathComponent
        guard ToolFiles.valid(name), let staging = try? ToolFiles.temporaryDirectory() else {
            pickerFailed()
            return
        }
        let job = ToolTransfer(folder: staging, name: name, phase: .preparing, uploadSource: selected)
        transfer = job
        message = ""
        Task { [weak self] in
            do {
                let file = try await Task.detached(priority: .userInitiated) {
                    try ToolFiles.stage(selected, in: staging, name: name)
                }.value
                guard let self, self.transfer?.id == job.id else {
                    try? FileManager.default.removeItem(at: staging)
                    return
                }
                self.transfer?.phase = .sending
                if !self.send("upload", file.path, folder, name) { self.cleanTransfer() }
            } catch {
                try? FileManager.default.removeItem(at: staging)
                if self?.transfer?.id == job.id {
                    self?.transfer = nil
                    self?.pickerFailed()
                }
            }
        }
    }

    func download(_ entry: RemoteEntry) {
        guard !AppRuntime.offline, canBrowse, let folder, !entry.dir, ToolFiles.valid(entry.name) else { return }
        guard let staging = try? ToolFiles.temporaryDirectory() else {
            message = String(localized: "Couldn’t prepare local storage.")
            return
        }
        transfer = ToolTransfer(folder: staging, name: entry.name, phase: .receiving, total: entry.size)
        if !send("download", folder, entry.name, staging.path) { cleanTransfer() }
    }

    func cancel() {
        guard let job = transfer else { return }
        switch job.phase {
        case .preparing:
            cleanTransfer()
            message = String(localized: "Transfer cancelled.")
        case .sending, .receiving:
            if send("cancel") { transfer?.phase = .cancelling }
        case .cancelling, .saving: break
        }
    }

    func finishExport(saved: Bool, destination: URL? = nil) {
        guard let job = transfer, job.phase == .saving else { return }
        if saved {
            onCompleted?(TransferRecord(name: destination?.lastPathComponent ?? job.name,
                                        device: device, upload: false, document: destination))
        }
        message = saved ? String(localized: "Saved") : String(localized: "Save cancelled.")
        cleanTransfer()
    }

    private func cleanTransfer() {
        export = nil
        let previous = transfer
        transfer = nil
        if !AppRuntime.offline, let dir = previous?.folder { try? FileManager.default.removeItem(at: dir) }
    }

    private func failTransfer(_ reason: String) {
        cleanTransfer()
        message = reason
    }

    func input(_ text: String) -> Bool {
        guard canType else { return false }
        if let problem = TerminalInput.problem(with: text) {
            switch problem {
            case .tooLong: message = String(localized: "Input exceeds 64 KiB. Shorten it before sending.")
            case .nullCharacter: message = String(localized: "Remove the null character before sending.")
            }
            return false
        }
        return send("input", text)
    }

    func resize(_ grid: TerminalGrid) {
        // The native renderer also emits a frame after a resize. Wait for
        // the first host-driven frame so resizing cannot unlock input early.
        guard canType, grid != lastSize else { return }
        if send("resize", String(grid.columns), String(grid.rows)) { lastSize = grid }
    }
}
