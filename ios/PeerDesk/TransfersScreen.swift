import SwiftUI

struct TransfersScreen: View {
    var isTab = false
    @EnvironmentObject private var session: Session

    @State private var clearing = false

    var body: some View {
        VStack(spacing: 0) {
            if !isTab {
                HStack {
                    Text("Transfers").font(.headline)
                    Spacer()
                    if !session.transfers.isEmpty { clear }
                }
                .frame(minHeight: 44)
                .padding(.horizontal, 14)
                Divider()
            }
            if session.transfers.isEmpty {
                FileEmptyState(title: "No completed transfers", icon: "arrow.up.arrow.down")
            } else {
                List(session.transfers) { record in
                    HStack(spacing: 12) {
                        Image(systemName: record.upload ? "arrow.up.to.line" : "arrow.down.to.line")
                            .foregroundStyle(Color.peerAction)
                            .accessibilityLabel(record.upload ? Text("Upload") : Text("Download"))
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: record.name).lineLimit(2).truncationMode(.middle)
                            ViewThatFits(in: .horizontal) {
                                HStack { details(record) }.fixedSize(horizontal: true, vertical: false)
                                VStack(alignment: .leading) { details(record) }
                            }
                            .font(.caption).foregroundStyle(Color.peerMuted)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "checkmark.circle").foregroundStyle(Color.peerSuccess)
                            .accessibilityHidden(true)
                    }
                    .frame(minHeight: 56)
                    .accessibilityElement(children: .combine)
                    .listRowBackground(isTab ? Color.peerPage : Color.peerSurface)
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .modifier(MainPageBackground(enabled: isTab))
        .navigationTitle("Transfers")
        .toolbar {
            if isTab && !session.transfers.isEmpty {
                ToolbarItem(placement: .primaryAction) { clear }
            }
        }
    }

    @ViewBuilder private func details(_ record: TransferRecord) -> some View {
        Text(verbatim: record.device).monospacedDigit()
        Text(record.date, format: .dateTime.month().day().hour().minute())
    }

    private var clear: some View {
        Button { clearing = true } label: {
            Text("Clear").frame(minWidth: 44, minHeight: 44)
        }
        .alert("Clear transfer history?", isPresented: $clearing) {
            Button("Clear", role: .destructive) { session.clearTransfers() }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Saved files will stay on your device.") }
    }
}

struct FileEmptyState: View {
    let title: LocalizedStringKey
    let icon: String

    var body: some View {
        GeometryReader { proxy in
            ScrollView {
                VStack(spacing: 12) {
                    if proxy.size.height > 148 {
                        Image(systemName: icon).font(.largeTitle)
                            .foregroundStyle(Color.peerMuted).accessibilityHidden(true)
                    }
                    Text(title).font(.headline).multilineTextAlignment(.center)
                }
                .padding(16)
                .frame(maxWidth: .infinity, minHeight: proxy.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

struct TransferStatus: View {
    let job: ToolTransfer
    let short: Bool
    let wide: Bool
    let cancel: () -> Void
    @State private var confirmCancel = false

    private func phaseName(_ phase: ToolTransfer.Phase) -> LocalizedStringKey {
        switch phase {
        case .preparing: return "Preparing file…"
        case .sending: return "Uploading…"
        case .receiving: return "Downloading…"
        case .saving: return "Choose where to save"
        case .cancelling: return "Cancelling…"
        }
    }

    var body: some View {
        let progress = Double(min(job.done, job.total)) / Double(max(1, job.total))
        return VStack(spacing: 4) {
            HStack(spacing: 6) {
                if job.total == 0 { ProgressView().controlSize(.small) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(phaseName(job.phase)).font(.subheadline.weight(.semibold)).lineLimit(1)
                    if !short {
                        Text(verbatim: job.name).font(.footnote).lineLimit(1).truncationMode(.middle)
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Text(phaseName(job.phase)))
                .accessibilityValue(Text(verbatim: job.name))
                if short && wide {
                    Text(verbatim: job.name).font(.footnote).foregroundStyle(Color.peerMuted)
                        .lineLimit(1).truncationMode(.middle).accessibilityHidden(true)
                }
                Spacer(minLength: 0)
                if job.total > 0 {
                    Text(progress, format: .percent.precision(.fractionLength(0)))
                        .font(.footnote.monospacedDigit()).fixedSize()
                }
                if job.phase != .saving && job.phase != .cancelling {
                    Button { confirmCancel = true } label: {
                        Image(systemName: "xmark.circle").toolGlyph().toolTarget()
                    }
                    .accessibilityLabel("Cancel transfer")
                    .accessibilityIdentifier("files.cancelTransfer")
                    .confirmationDialog("Cancel this transfer?", isPresented: $confirmCancel,
                                        titleVisibility: .visible) {
                        Button("Cancel transfer", role: .destructive, action: cancel)
                        Button("Continue transfer", role: .cancel) {}
                    } message: { Text(verbatim: job.name) }
                }
            }
            .frame(minHeight: 44)
            if job.total > 0 {
                ProgressView(value: progress).accessibilityHidden(true)
                if !short {
                    Text(verbatim: ToolFiles.size(job.done) + " / " + ToolFiles.size(job.total))
                        .font(.footnote.monospacedDigit()).foregroundStyle(Color.peerMuted)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
        .padding(.horizontal, 12).padding(.vertical, short ? 2 : 8)
        .background(Color.peerSoft)
    }
}
