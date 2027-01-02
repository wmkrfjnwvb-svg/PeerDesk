import Foundation

/// Search only the latest output frame. The local editor and its hidden draft
/// are deliberately not part of the searchable text.
struct TerminalMatches {
    let text: String
    let ranges: [Range<String.Index>]
    let index: Int

    init(text: String, query: String, index: Int) {
        self.text = text
        var hits = [Range<String.Index>]()
        if !query.isEmpty {
            var cursor = text.startIndex
            while cursor < text.endIndex,
                  let hit = text.range(of: query, options: .caseInsensitive, range: cursor..<text.endIndex),
                  !hit.isEmpty {
                hits.append(hit)
                cursor = hit.upperBound
            }
        }
        ranges = hits
        self.index = hits.isEmpty ? 0 : min(max(0, index), hits.count - 1)
    }

    var active: Range<String.Index>? { ranges.isEmpty ? nil : ranges[index] }

    func step(back: Bool) -> Int {
        guard !ranges.isEmpty else { return 0 }
        return (index + (back ? ranges.count - 1 : 1)) % ranges.count
    }
}

/// Private drafts are submitted only by Return or its on-screen equivalent.
/// Editing shortcuts must never carry a draft into a different remote prompt.
struct TerminalInput {
    let payload: String
    private let interrupt: Bool
    private let includesDraft: Bool

    enum Problem { case tooLong, nullCharacter }

    // The mobile bridge accepts a single C string of at most 65,536 UTF-8
    // bytes, including Return or any escape sequence. Never truncate a paste.
    static func problem(with payload: String) -> Problem? {
        if payload.utf8.count > 65_536 { return .tooLong }
        return payload.utf8.contains(0) ? .nullCharacter : nil
    }

    func clearsDraft(sent: Bool) -> Bool { interrupt || (sent && includesDraft) }

    init(draft: String, hidden: Bool, shortcut: String? = nil) {
        if let shortcut {
            interrupt = shortcut == "\u{03}" || shortcut == "\u{1b}"
            includesDraft = !hidden && !interrupt
            payload = (includesDraft ? draft : "") + shortcut
        } else {
            interrupt = false
            includesDraft = true
            payload = draft + "\r"
        }
    }
}

struct TerminalFrame: Decodable, Equatable {
    let text: String
    let cols, rows: Int
    let cursorRow, cursorCol: Int?
    let cursorVisible: Bool?
    var historyRows: Int? = nil
    var historyOffset: Int { min(512, max(0, historyRows ?? 0)) }

    func cursor(cell: CGSize) -> CGRect? {
        guard cursorVisible == true, let col = cursorCol, let row = cursorRow,
              col >= 0, col < cols, row >= 0, row < rows else { return nil }
        return CGRect(x: cell.width * CGFloat(col), y: cell.height * CGFloat(row + historyOffset),
                      width: cell.width, height: cell.height)
    }
}

struct RemotePlace: Decodable, Identifiable {
    let label: String
    let path: String
    var id: String { path }
}

struct RemoteEntry: Decodable, Identifiable {
    let name: String
    let dir: Bool
    let size: UInt64
    let modified: UInt64?
    var id: String { name }

    init(name: String, dir: Bool, size: UInt64, modified: UInt64? = nil) {
        self.name = name
        self.dir = dir
        self.size = size
        self.modified = modified
    }

    private var timestamp: UInt64? {
        guard let modified, (1...253_402_300_799).contains(modified) else { return nil }
        return modified
    }

    var modificationDate: Date? {
        timestamp.map { Date(timeIntervalSince1970: TimeInterval($0)) }
    }

    /// Ordering belongs to this session only. Never turn a display name into
    /// a path component or imply a size for a directory.
    enum Order: String, CaseIterable {
        case name, newest, largest

        func sorted(_ entries: [RemoteEntry]) -> [RemoteEntry] {
            entries.sorted { left, right in
                if left.dir != right.dir { return left.dir }
                if self == .newest && left.timestamp != right.timestamp {
                    return (left.timestamp ?? 0) > (right.timestamp ?? 0)
                }
                if self == .largest && !left.dir && left.size != right.size {
                    return left.size > right.size
                }
                return left.name.localizedStandardCompare(right.name) == .orderedAscending
            }
        }
    }

    /// Search only the entries already supplied for the current folder.
    /// Use each original name for navigation and transfer operations.
    static func matching(_ query: String, in entries: [RemoteEntry]) -> [RemoteEntry] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !needle.isEmpty else { return entries }
        return entries.filter { $0.name.localizedStandardContains(needle) }
    }
}

enum ToolEvent: Decodable {
    case verified(String), ready, places([RemotePlace]), listing(String, [RemoteEntry], Bool), created(String)
    case progress(UInt64, UInt64), uploaded(String), downloaded(String, String)
    case screen(TerminalFrame), error(String), ended(String), credentialNeeded, unknown

    private enum Key: String, CodingKey {
        case type, path, items, truncated, name, done, total, message, fingerprint
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: .type) {
        case "ready": self = try c.decodeIfPresent(String.self, forKey: .fingerprint).map(Self.verified) ?? .ready
        case "created": self = .created(try c.decode(String.self, forKey: .name))
        case "places": self = .places(try c.decode([RemotePlace].self, forKey: .items))
        case "list":
            self = .listing(try c.decode(String.self, forKey: .path),
                            try c.decode([RemoteEntry].self, forKey: .items),
                            try c.decodeIfPresent(Bool.self, forKey: .truncated) ?? false)
        case "progress":
            self = .progress(try c.decode(UInt64.self, forKey: .done), try c.decode(UInt64.self, forKey: .total))
        case "uploaded": self = .uploaded(try c.decode(String.self, forKey: .name))
        case "downloaded":
            self = .downloaded(try c.decode(String.self, forKey: .name), try c.decode(String.self, forKey: .path))
        case "screen": self = .screen(try TerminalFrame(from: decoder))
        case "error": self = .error(try c.decodeIfPresent(String.self, forKey: .message) ?? "")
        case "credential_needed": self = .credentialNeeded
        case "ended": self = .ended(try c.decodeIfPresent(String.self, forKey: .message) ?? "")
        default: self = .unknown
        }
    }
}

/// Treat a remote path as opaque. Never hand it to a local file operation.
enum ToolFiles {
    static func child(_ name: String, in directory: String) -> String? {
        guard !directory.isEmpty, !directory.utf8.contains(0), valid(name) else { return nil }
        if directory.hasSuffix("/") || directory.hasSuffix("\\") { return directory + name }
        let windows = directory.hasPrefix("\\\\") || directory.dropFirst().first == ":"
        return directory + (windows ? "\\" : "/") + name
    }

    static func validFolderName(_ name: String, in entries: [RemoteEntry]) -> Bool {
        valid(name) && !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
        !entries.contains { $0.name == name } && !name.contains(where: \.isNewline)
    }

    static func valid(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".."
            && !name.contains("/") && !name.contains("\\") && !name.utf8.contains(0)
    }
}
