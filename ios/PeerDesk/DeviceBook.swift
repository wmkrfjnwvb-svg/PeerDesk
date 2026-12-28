import Foundation

struct BookEntry: Codable, Identifiable, Equatable {
    let code, name: String
    var favorite: Bool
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
    }
}

struct DeviceBook: Codable {
    private(set) var devices: [BookEntry] = []

    init() {}

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let entries = try values.decode([BookEntry].self, forKey: .devices)
        guard Set(entries.map(\.code)).count == entries.count else { throw CocoaError(.coderReadCorrupt) }
        devices = entries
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
        guard devices.count < 200 else { return [] }
        let saved = Set(devices.map(\.code))
        return history.filter { $0.server == endpoint && !saved.contains($0.code) }
    }

    mutating func save(_ entry: BookEntry) {
        remove(entry)
        devices.append(entry)
    }

    mutating func remove(_ entry: BookEntry) {
        devices.removeAll { $0.code == entry.code }
    }
}
