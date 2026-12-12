import StoreKit
import SwiftUI

/// An update must never interrupt the remote desktop or redirect a locally installed build.
struct StoreUpdate: ViewModifier {
    let idle: Bool
    @Environment(\.openURL) private var openURL
    @State private var offer: StoreRelease?
    @State private var checked = false

    func body(content: Content) -> some View {
        content
            .task(id: idle) {
                guard idle, !checked else { return }
                let release = await Self.latest()
                guard !Task.isCancelled else { return }
                checked = true
                offer = release
            }
            .alert("PeerDesk update available", isPresented: Binding(
                get: { idle && offer != nil },
                set: { if !$0 { offer = nil } }
            ), presenting: offer) { release in
                Button("Update in App Store") {
                    if let url = release.url { openURL(url) }
                }
                Button("Later", role: .cancel) {}
            } message: { release in
                Text(verbatim: "PeerDesk \(release.version)")
            }
    }

    private static func latest() async -> StoreRelease? {
        #if DEBUG
        return nil
        #else
        guard let transaction = try? await AppTransaction.shared,
              case .verified(let purchase) = transaction,
              purchase.environment == .production,
              let id = purchase.appID, id > 0,
              let bundle = Bundle.main.bundleIdentifier, bundle == purchase.bundleID,
              let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
              var lookup = URLComponents(string: "https://itunes.apple.com/lookup")
        else { return nil }
        var query = [URLQueryItem(name: "id", value: String(id))]
        if let region = Locale.current.region?.identifier, region.count == 2 {
            query.append(URLQueryItem(name: "country", value: region))
        }
        lookup.queryItems = query
        guard let url = lookup.url, !Task.isCancelled else { return nil }
        let request = URLRequest(url: url, timeoutInterval: 8)
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              (response as? HTTPURLResponse)?.statusCode == 200,
              response.url?.host == "itunes.apple.com", response.url?.scheme == "https"
        else { return nil }
        return StoreRelease.available(data, appID: id, bundle: bundle, installed: installed)
        #endif
    }
}
