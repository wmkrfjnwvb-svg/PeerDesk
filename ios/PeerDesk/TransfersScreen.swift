import SwiftUI

struct TransfersScreen: View {
    var isTab = false
    var openFiles: (() -> Void)? = nil
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var direction = 0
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
                if let openFiles { empty(openFiles) }
                else { FileEmptyState(title: "No completed transfers", icon: "arrow.up.arrow.down") }
            } else {
                if isTab {
                    Picker("Transfers", selection: $direction) {
                        Text("All").tag(0)
                        Text("Uploads").tag(1)
                        Text("Downloads").tag(2)
                    }
                    .pickerStyle(.segmented).padding(.horizontal, 18).padding(.vertical, 10)
                }
                let records = session.transfers.filter { direction == 0 || $0.upload == (direction == 1) }
                if records.isEmpty {
                    Text("No transfers in this direction.").font(.subheadline)
                        .foregroundStyle(Color.peerMuted).padding(.vertical, 28)
                }
                List(records) { record in
                    HStack(spacing: 12) {
                        let tint = record.upload ? Color.peerAction : Color.peerSuccess
                        Image(systemName: record.upload ? "arrow.up.to.line" : "arrow.down.to.line")
                            .foregroundStyle(tint)
                            .frame(width: 38, height: 38)
                            .background(tint.opacity(0.09), in: RoundedRectangle(cornerRadius: 11))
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
                if let openFiles {
                    ToolbarItem(placement: .topBarLeading) {
                        Button(action: openFiles) { Image(systemName: "plus").toolTarget() }
                            .accessibilityLabel("New transfer")
                    }
                }
            }
        }
    }

    private func empty(_ action: @escaping () -> Void) -> some View {
        GeometryReader { proxy in
            ScrollView {
                VStack(spacing: 12) {
                    if heightClass != .compact && typeSize < .xxLarge && proxy.size.height > 320 {
                        ZStack(alignment: .bottomTrailing) {
                            Image(systemName: "folder.fill")
                                .font(.system(size: 80)).foregroundStyle(Color.peerPrimary.gradient)
                            Image(systemName: "arrow.up.arrow.down")
                                .font(.headline.weight(.semibold)).foregroundStyle(.white)
                                .frame(width: 38, height: 38)
                                .background(Color.blue, in: Circle())
                                .overlay(Circle().stroke(Color.peerPage, lineWidth: 3))
                                .offset(x: 8, y: -6)
                        }.accessibilityHidden(true).padding(.bottom, 8)
                    }
                    Text("No completed transfers").font(.headline)
                    Text("Connect to a device to send or receive files.")
                        .font(.subheadline).foregroundStyle(Color.peerMuted)
                    Button(action: action) { Label("New transfer", systemImage: "folder") }
                        .buttonStyle(PeerActionStyle()).padding(.top, 6)
                        .accessibilityIdentifier("transfers.openFiles")
                }
                .multilineTextAlignment(.center).padding(.horizontal, 26).padding(.vertical, 16)
                .frame(maxWidth: .infinity, minHeight: proxy.size.height * 0.82)
            }.scrollBounceBehavior(.basedOnSize)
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
