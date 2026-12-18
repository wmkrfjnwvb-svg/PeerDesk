import Foundation

enum UpdateCheck: Equatable {
    case available(StoreRelease)
    case current
    case notFromStore
    case unavailable
}

/// Only the verified App Store product ID can become the update destination.
struct StoreRelease: Decodable, Equatable {
    let trackId: UInt64
    let bundleId: String
    let version: String

    private struct Lookup: Decodable { let results: [StoreRelease] }

    var url: URL? { URL(string: "https://apps.apple.com/app/id\(trackId)") }

    static func available(_ data: Data, appID: UInt64, bundle: String, installed: String) -> Self? {
        if case .available(let release) = check(data, appID: appID, bundle: bundle, installed: installed) {
            return release
        }
        return nil
    }

    static func check(_ data: Data, appID: UInt64, bundle: String, installed: String) -> UpdateCheck {
        guard appID > 0, !bundle.isEmpty,
              let current = components(installed),
              let lookup = try? JSONDecoder().decode(Lookup.self, from: data),
              let release = lookup.results.first(where: { $0.trackId == appID && $0.bundleId == bundle }),
              let next = components(release.version)
        else { return .unavailable }
        return current.lexicographicallyPrecedes(next) ? .available(release) : .current
    }

    private static func components(_ version: String) -> [Int]? {
        let parts = version.split(separator: ".", omittingEmptySubsequences: false)
        guard (1...3).contains(parts.count) else { return nil }
        var result = [0, 0, 0]
        for (i, part) in parts.enumerated() {
            guard !part.isEmpty, part.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(part) else {
                return nil
            }
            result[i] = n
        }
        return result
    }
}
