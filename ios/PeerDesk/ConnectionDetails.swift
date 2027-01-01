import SwiftUI
import UIKit
import UniformTypeIdentifiers

struct LinkMeter: View {
    let bars: Int
    var body: some View {
        HStack(alignment: .bottom, spacing: 2) {
            ForEach(1...4, id: \.self) { index in
                RoundedRectangle(cornerRadius: 1)
                    .fill(index <= bars ? color : Color.peerMuted.opacity(0.3))
                    .frame(width: 3, height: CGFloat(2 + index * 3))
            }
        }
    }
    private var color: Color {
        bars == 1 ? .peerDanger : bars == 2 ? .peerWarning : .peerSuccess
    }
}

/// Anchored inside the remote canvas, never presented as a phone sheet.
/// The scroll view also accommodates accessibility text and short landscape.
struct ConnectionDetails: View {
    @ObservedObject var session: Session
    let close: () -> Void
    let collapse: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var showGuide = false
    @State private var copied = false
    @State private var statsVisible = false

    var body: some View {
        GeometryReader { space in
            VStack(spacing: 0) {
                header
                ScrollViewReader { reader in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 2) {
                            if !session.notice.isEmpty {
                                Label(session.notice, systemImage: "exclamationmark.triangle")
                                    .font(.footnote).foregroundStyle(Color.peerWarning)
                                    .padding(.horizontal, 8).padding(.vertical, 4)
                            }
                            ForEach(DesktopPath.allCases, id: \.self) { option($0) }.id("routes")
                            statistics.id("measurements")
                        }
                    }
                    .scrollBounceBehavior(.basedOnSize)
                    if space.size.height >= 168 {
                        HStack(spacing: 4) {
                            Label("Encrypted", systemImage: "checkmark.shield")
                                .foregroundStyle(Color.peerSuccess)
                            Spacer(minLength: 0)
                            Button {
                                statsVisible.toggle()
                                reader.scrollTo(statsVisible ? "measurements" : "routes", anchor: .top)
                            } label: {
                                HStack(spacing: 3) {
                                    Text(statsVisible ? LocalizedStringKey("Routes") : "Connection metrics")
                                    Image(systemName: statsVisible ? "chevron.up" : "chevron.down")
                                }
                                .frame(minHeight: 44)
                            }.accessibilityIdentifier("assistant.metrics")
                            Button(action: copyMetrics) {
                                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                                    .font(.subheadline).toolTarget().foregroundStyle(Color.peerMuted)
                            }.disabled(AppRuntime.offline).accessibilityLabel(copied ? Text("Copied") : Text("Copy diagnostics"))
                        }
                        .lineLimit(1).font(.caption).padding(.leading, 10).frame(height: 44)
                    }
                }
            }.padding(.horizontal, 7)
        }
        .foregroundStyle(Color.peerInk)
        .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Color.peerEdge).allowsHitTesting(false))
        .shadow(color: .black.opacity(0.2), radius: 16, y: 5)
        .accessibilityAddTraits(.isModal)
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { copied = false }
        }
    }

    private var header: some View {
        HStack(spacing: 0) {
            Button(action: close) {
                Image(systemName: "chevron.left").font(.subheadline).toolTarget()
            }.accessibilityLabel("Done")
            VStack(alignment: .leading, spacing: 2) {
                Text("Connection details").font(.subheadline.weight(.semibold))
                Text(verbatim: session.name).font(.caption2).foregroundStyle(Color.peerMuted).truncationMode(.middle)
            }
            Spacer(minLength: 5)
            VStack(alignment: .trailing, spacing: 2) {
                let path = session.currentPath == .relay ? String(localized: "Relay") :
                    session.currentPath == .direct ? "P2P" : "—"
                Text(verbatim: String(localized: "Using") + " " + path).font(.caption.weight(.semibold))
                let latency = session.sample?.rtt_ms.map { "\($0) ms" } ?? "—"
                let loss = session.sample?.loss_permille.map { String(format: "%.1f%%", Double($0) / 10) } ?? "—"
                Text(verbatim: latency + " · " + loss).font(.caption2.monospacedDigit()).foregroundStyle(Color.peerMuted)
            }
            Button(action: collapse) {
                Image(systemName: "chevron.up").font(.subheadline).toolTarget()
            }.accessibilityLabel("Hide toolbar")
        }.frame(height: 44).lineLimit(1).minimumScaleFactor(0.78)
    }

    private var statistics: some View {
        VStack(alignment: .leading, spacing: 8) {
            Divider()
            if let sample = session.sample {
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), alignment: .leading),
                                         count: typeSize.isAccessibilitySize ? 1 : 2),
                          alignment: .leading, spacing: 8) {
                    stat("Latency", sample.rtt_ms.map { "\($0) ms" })
                    stat("Packet loss", sample.loss_permille.map { String(format: "%.1f%%", Double($0) / 10) })
                    if let w = sample.width, let h = sample.height, w > 0, h > 0 {
                        stat("Resolution", "\(w) × \(h)")
                    }
                    stat("Frame rate", sample.fps.map { "\($0) fps" })
                }
            }
            AccessLabel(access: session.controls.access).font(.caption)
            let code = RecentDevice(form: session.form, name: nil, os: nil).formattedCode
            if session.name != code {
                Text(verbatim: code).font(.caption.monospacedDigit())
                    .foregroundStyle(Color.peerMuted).textSelection(.enabled)
            }
            DisclosureGroup(isExpanded: $showGuide) {
                TouchGuide().padding(.vertical, 8)
            } label: { Label("Touch gestures", systemImage: "hand.tap").font(.subheadline) }
            .frame(minHeight: 44)
        }.padding(.horizontal, 10)
    }

    private func copyMetrics() {
        guard !AppRuntime.offline else { return }
        // Never place device codes, host names, addresses or notices on the pasteboard.
        var report = session.metrics
        if let loss = session.sample?.loss_permille {
            report += String(format: " · loss %.1f%%", Double(loss) / 10)
        }
        if let width = session.sample?.width, let height = session.sample?.height {
            report += " · \(width) × \(height)"
        }
        UIPasteboard.general.setItems([[UTType.utf8PlainText.identifier: report]],
                                       options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)])
        copied = true
    }

    private func stat(_ label: LocalizedStringKey, _ value: String?) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label).font(.caption).foregroundStyle(Color.peerMuted)
            Text(verbatim: value ?? "—").font(.subheadline.monospacedDigit().weight(.medium))
        }.accessibilityElement(children: .combine)
    }

    private func option(_ path: DesktopPath) -> some View {
        let active = session.currentPath == path
        let pending = session.pendingPath == path
        let primary = path == .direct
        return Button { session.requestPath(path) } label: {
            HStack(spacing: 10) {
                Image(systemName: primary ? "arrow.left.arrow.right" : "server.rack")
                    .foregroundStyle(active ? Color.peerAction : Color.peerMuted)
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(primary ? LocalizedStringKey("P2P") : "Relay").font(.subheadline.weight(.semibold))
                            .foregroundStyle(active ? Color.peerAction : Color.peerInk)
                        if primary { Text("Default").font(.caption2).foregroundStyle(Color.peerMuted) }
                    }
                    Text(primary ? LocalizedStringKey("Between devices, usually with lower latency") : "Via server, if P2P is unstable")
                        .font(.caption).foregroundStyle(Color.peerMuted)
                }
                Spacer(minLength: 0)
                if pending { ProgressView().controlSize(.small) }
                else {
                    Image(systemName: active ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(active ? Color.peerAction : Color.peerMuted)
                }
            }
            .multilineTextAlignment(.leading)
            .padding(.horizontal, 10).padding(.vertical, 3).frame(minHeight: 51)
            .background(active ? Color.peerSoft : Color.peerSurface, in: RoundedRectangle(cornerRadius: 9))

            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(active || session.pendingPath != nil || !session.connected || AppRuntime.offline)
        .accessibilityIdentifier("assistant.route." + path.rawValue)
        .accessibilityAddTraits(active ? .isSelected : [])
    }
}
