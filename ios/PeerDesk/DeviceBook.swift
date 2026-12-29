import Foundation

struct BookEntry: Codable, Identifiable, Equatable {
    let code, name: String
    var favorite: Bool
    var group: [String]?
    var id: String { code }

    init?(code: String, name: String, favorite: Bool) {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard code.utf8.count == 9, code.utf8.allSatisfy({ (48...57).contains($0) }),
              (1...40).contains(title.unicodeScalars.count),
              !title.unicodeScalars.contains(where: { $0.properties.generalCategory == .control })
        else { return nil }
        self.code = code
        self.name = title
        self.favorite = favorite
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        guard let entry = try BookEntry(code: values.decode(String.self, forKey: .code),
                                        name: values.decode(String.self, forKey: .name),
                                        favorite: values.decode(Bool.self, forKey: .favorite))
        else { throw CocoaError(.coderReadCorrupt) }
        self = entry
        group = try values.decodeIfPresent([String].self, forKey: .group)
        if let group {
            guard group.count <= DeviceOrganization.maxDepth, group.allSatisfy({ name in
                (1...40).contains(name.unicodeScalars.count) &&
                name.trimmingCharacters(in: .whitespacesAndNewlines) == name &&
                !name.unicodeScalars.contains { $0.properties.generalCategory == .control }
            }) else { throw CocoaError(.coderReadCorrupt) }
        }
    }
}

struct DeviceBook: Codable {
    static let limit = 5000
    var full: Bool { devices.count >= Self.limit }
    func canSave(_ entry: BookEntry) -> Bool {
        !full || devices.contains { $0.code == entry.code }
    }

    private(set) var devices: [BookEntry] = []

    init() {}

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(entries: values.decode([BookEntry].self, forKey: .devices))
    }

    init(entries: [BookEntry]) throws {
        guard entries.count <= Self.limit, Set(entries.map(\.code)).count == entries.count else { throw CocoaError(.coderReadCorrupt) }
        devices = entries
    }

    func including(_ peers: [BookEntry]) -> DeviceBook {
        var result = self
        var codes = Set(devices.map(\.code))
        result.devices.append(contentsOf: peers.filter { codes.insert($0.code).inserted })
        return result
    }

    func matching(_ query: String) -> [BookEntry] {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let code = term.filter { !$0.isWhitespace }
        return devices.filter {
            term.isEmpty || $0.code.contains(code) || $0.name.localizedCaseInsensitiveContains(term)
        }.sorted {
            if $0.favorite != $1.favorite { return $0.favorite }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    // A book entry has no server field. Suggest only peers that would resolve
    // to the same endpoint when the user later opens this book.
    func suggestions(in history: [RecentDevice], endpoint: String) -> [RecentDevice] {
        guard !full else { return [] }
        let saved = Set(devices.map(\.code))
        return history.filter { $0.server == endpoint && !saved.contains($0.code) }
    }

    mutating func save(_ entry: BookEntry) {
        guard canSave(entry) else { return }
        remove(entry)
        devices.append(entry)
    }

    mutating func remove(_ entry: BookEntry) {
        devices.removeAll { $0.code == entry.code }
    }
}

// Group IDs and sort order stay on this device. Only the path travels with an entry.
struct DeviceGroup: Codable, Identifiable, Equatable {
    var id = UUID().uuidString
    var name: String
    var parent: String?
}

struct DeviceOrganization: Codable, Equatable {
    enum Order: String, Codable, CaseIterable {
        case favorites = "Favorites first", name = "Name", code = "Device code", recent = "Recent devices"
    }
    enum Filter: String, CaseIterable {
        case all = "All devices", recent = "Recent devices", windows = "Windows", mac = "macOS"
        case linux = "Linux", android = "Android", unknown = "Unknown platform"
    }

    static let maxDepth = 4
    private(set) var groups = [DeviceGroup]()
    private(set) var members = [String: String]()
    var order: Order = .favorites
    var descending = false

    func group(_ id: String?) -> DeviceGroup? { groups.first { $0.id == id } }
    func path(_ id: String?) -> [DeviceGroup] {
        var nodes = [DeviceGroup]()
        var node = group(id)
        while let next = node, nodes.count < Self.maxDepth {
            nodes.insert(next, at: 0)
            node = group(next.parent)
        }
        return nodes
    }

    func fullName(_ id: String?) -> String { path(id).map(\.name).joined(separator: " / ") }

    var ordered: [DeviceGroup] {
        func children(_ parent: String?, depth: Int) -> [DeviceGroup] {
            guard depth < Self.maxDepth else { return [] }
            return groups.filter { $0.parent == parent }
                .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
                .flatMap { [$0] + children($0.id, depth: depth + 1) }
        }
        return children(nil, depth: 0)
    }

    func valid(_ name: String, parent: String?, updating: String? = nil) -> Bool {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return (parent == nil || group(parent) != nil) && path(parent).count < Self.maxDepth &&
            (1...40).contains(title.unicodeScalars.count) &&
            !title.unicodeScalars.contains { $0.properties.generalCategory == .control } &&
            !groups.contains { $0.parent == parent && $0.id != updating &&
                $0.name.caseInsensitiveCompare(title) == .orderedSame }
    }

    @discardableResult
    mutating func save(_ name: String, parent: String? = nil, updating: String? = nil) -> String? {
        guard valid(name, parent: parent, updating: updating) else { return nil }
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if let updating {
            guard let index = groups.firstIndex(where: { $0.id == updating && $0.parent == parent }) else { return nil }
            groups[index].name = title
            return updating
        }
        let node = DeviceGroup(name: title, parent: parent)
        groups.append(node)
        return node.id
    }

    mutating func remove(_ id: String) {
        guard let node = group(id) else { return }
        groups.removeAll { $0.id == id }
        members = members.filter { $0.value != id }
        for index in groups.indices where groups[index].parent == id {
            let original = groups[index].name
            var name = original
            var n = 2
            while groups.contains(where: { $0.parent == node.parent && $0.name.caseInsensitiveCompare(name) == .orderedSame }) {
                let suffix = " (" + String(n) + ")"
                name = String(original.unicodeScalars.prefix(40 - suffix.count)) + suffix
                n += 1
            }
            groups[index].parent = node.parent
            groups[index].name = name
        }
    }

    mutating func move(_ code: String, to id: String?) {
        guard id == nil || group(id) != nil else { return }
        members[code] = id
    }

    func pathNames(_ code: String) -> [String] { path(members[code]).map(\.name) }

    mutating func applyPaths(_ book: DeviceBook) {
        members.removeAll()
        var ids: [String: [String: String]] = [:]
        for group in groups { ids[group.parent ?? "", default: [:]][group.name] = group.id }
        for entry in book.devices {
            var parent: String?
            for name in entry.group ?? [] {
                if let id = ids[parent ?? ""]?[name] { parent = id }
                else {
                    let group = DeviceGroup(name: name, parent: parent)
                    groups.append(group)
                    ids[parent ?? "", default: [:]][name] = group.id
                    parent = group.id
                }
            }
            members[entry.code] = parent
        }
    }

    mutating func retain(_ book: DeviceBook) {
        let codes = Set(book.devices.map(\.code))
        members = members.filter { codes.contains($0.key) && group($0.value) != nil }
    }

    // nil shows the whole book. The empty string is reserved for ungrouped devices.
    func visible(_ devices: [BookEntry], selected: String?, filter: Filter, recent: [RecentDevice]) -> [BookEntry] {
        let rows = devices.filter { entry in
            if let selected {
                let id = members[entry.code]
                if selected.isEmpty ? id != nil : !path(id).contains(where: { $0.id == selected }) { return false }
            }
            let peer = recent.first { $0.code == entry.code }
            switch filter {
            case .all: return true
            case .recent: return peer != nil
            case .unknown: return peer?.os.isEmpty ?? true
            default: return peer?.os == filter.rawValue
            }
        }
        return rows.sorted { a, b in
            switch order {
            case .favorites:
                if a.favorite != b.favorite { return a.favorite }
                return a.name.localizedStandardCompare(b.name) == .orderedAscending
            case .name:
                let result = a.name.localizedStandardCompare(b.name)
                if result == .orderedSame { return a.code < b.code }
                return result == (descending ? .orderedDescending : .orderedAscending)
            case .code: return descending ? a.code > b.code : a.code < b.code
            case .recent:
                guard let first = recent.firstIndex(where: { $0.code == a.code }) else { return false }
                guard let second = recent.firstIndex(where: { $0.code == b.code }) else { return true }
                return descending ? first > second : first < second
            }
        }
    }
}
