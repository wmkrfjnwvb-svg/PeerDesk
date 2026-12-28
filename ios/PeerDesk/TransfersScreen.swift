import SwiftUI
import UIKit
import QuickLook
import UniformTypeIdentifiers

struct TransfersScreen: View {
    var isTab = false
    var openFiles: (() -> Void)? = nil
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var direction = 0
    @EnvironmentObject private var session: Session

    @State private var clearing = false
    @State private var removing: TransferRecord?
    @State private var presentation: TransferPresentation?
    @State private var openIn: TransferPresentation?
    @State private var retryAction = TransferAction.preview
    @State private var noApplication = false
    @State private var unavailable = false
    @State private var retry: TransferRecord?
    @State private var selecting = false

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
                        Button { present(record, action: .preview) } label: {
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
                                .accessibilityElement(children: .combine)
                                Spacer(minLength: 0)
                            }
                            .frame(minHeight: 56).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityHint("Open file")
                        .accessibilityIdentifier("transfer.open")
                        .disabled(record.document == nil)
                        actions(record)
                    }
                    .frame(minHeight: 56)
                    .listRowBackground(isTab ? Color.peerPage : Color.peerSurface)
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .modifier(MainPageBackground(enabled: isTab))
        .navigationTitle("Transfers")
        .onChange(of: session.transfers.isEmpty) { _, empty in
            if empty {
                direction = 0
                presentation = nil
                selecting = false
                retry = nil
                removing = nil
            }
        }
        .background { OpenInAnchor(item: $openIn, noApplication: $noApplication) }
        .alert("No compatible app installed", isPresented: $noApplication) {
            Button("Close", role: .cancel) {}
        }
        .sheet(item: $presentation) { item in
            if item.action == .preview {
                NavigationStack {
                    TransferSheet(item: item)
                        .navigationTitle(item.url.lastPathComponent)
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") { presentation = nil }
                            }
                        }
                }
            } else { TransferSheet(item: item) }
        }
        .fileImporter(isPresented: $selecting, allowedContentTypes: [.data]) { result in
            guard let record = retry else { return }
            retry = nil
            guard case let .success(url) = result else { return }
            // Some export providers return the destination without a read grant.
            // Resume the original action only after the user re-selects the same file.
            guard record.matches(url), session.transfers.contains(where: { $0.id == record.id }),
                  let item = TransferPresentation(url: url, action: retryAction) else {
                unavailable = true
                return
            }
            show(item)
        }
        .fileDialogDefaultDirectory(retry?.document?.deletingLastPathComponent())
        .alert("File unavailable", isPresented: $unavailable) {
            if retry != nil {
                Button("Select original file") { selecting = true }
            }
            Button("Cancel", role: .cancel) { retry = nil }
        } message: {
            if let retry {
                Text("Select “\(retry.name)” in Files to allow access.")
            } else {
                Text("The file may have moved or access has expired.")
            }
        }
        .alert("Remove transfer record?", isPresented: Binding(get: { removing != nil },
               set: { if !$0 { removing = nil } }), presenting: removing) { record in
            Button("Remove record", role: .destructive) { session.removeTransfer(record) }
            Button("Cancel", role: .cancel) {}
        } message: { record in
            Text(verbatim: record.name) + Text("\n") + Text("Files on both devices will stay intact.")
        }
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

    private func actions(_ record: TransferRecord) -> some View {
        Menu {
            Button { present(record, action: .openWith) } label: {
                Label("Open with…", systemImage: "arrow.up.forward.app")
            }.disabled(record.document == nil)
            Button { present(record, action: .folder) } label: {
                Label("Open containing folder", systemImage: "folder")
            }.disabled(record.document == nil)
            Button { present(record, action: .share) } label: {
                Label("Share", systemImage: "square.and.arrow.up")
            }.disabled(record.document == nil)
            Divider()
            Button(role: .destructive) { removing = record } label: {
                Label("Remove record", systemImage: "trash")
            }
        } label: {
            Image(systemName: "ellipsis").font(.body.weight(.semibold))
                .foregroundStyle(Color.peerMuted).frame(width: 44, height: 44).contentShape(Rectangle())
        }
        .accessibilityLabel("More actions")
        .accessibilityValue(Text(verbatim: record.name))
        .accessibilityIdentifier("transfer.actions")
    }

    private func present(_ record: TransferRecord, action: TransferAction) {
        retry = nil
        guard let url = record.document, let item = TransferPresentation(url: url, action: action) else {
            if action != .folder && record.document != nil { retry = record; retryAction = action }
            unavailable = true
            return
        }
        show(item)
    }

    private func show(_ item: TransferPresentation) {
        if item.action == .openWith ||
            (item.action == .preview && !QLPreviewController.canPreview(item.url as NSURL)) {
            openIn = item
        } else {
            presentation = item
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

// Hold the security scope only while the system sheet is using this document.
// The history never keeps a bookmark, a grant, or a copy of the file.
private enum TransferAction { case preview, openWith, folder, share }

private final class TransferPresentation: Identifiable {
    let url: URL
    let action: TransferAction
    private let scoped: Bool

    init?(url: URL, action: TransferAction) {
        guard url.isFileURL, !url.hasDirectoryPath else { return nil }
        self.url = url
        self.action = action
        scoped = url.startAccessingSecurityScopedResource()
        if action != .folder && !FileManager.default.isReadableFile(atPath: url.path) { return nil }
    }

    deinit { if scoped { url.stopAccessingSecurityScopedResource() } }
}

private struct TransferSheet: UIViewControllerRepresentable {
    let item: TransferPresentation

    final class Source: NSObject, QLPreviewControllerDataSource {
        let item: TransferPresentation
        init(_ item: TransferPresentation) { self.item = item }
        func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }
        func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem {
            item.url as NSURL
        }
    }
    func makeCoordinator() -> Source { Source(item) }

    func makeUIViewController(context: Context) -> UIViewController {
        if item.action == .preview {
            let preview = QLPreviewController()
            preview.dataSource = context.coordinator
            return preview
        }
        if item.action == .share {
            return UIActivityViewController(activityItems: [item.url], applicationActivities: nil)
        }
        // Files can start in a provider's folder without requesting permission for its contents.
        let browser = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: false)
        browser.directoryURL = item.url.deletingLastPathComponent()
        return browser
    }

    func updateUIViewController(_ controller: UIViewController, context: Context) {}
}

// Anchor the system Open In menu in this window, including iPad split view.
// Keep both the controller and the document security scope alive until dismissal.
private struct OpenInAnchor: UIViewRepresentable {
    @Binding var item: TransferPresentation?
    @Binding var noApplication: Bool

    final class Coordinator: NSObject, UIDocumentInteractionControllerDelegate {
        var controller: UIDocumentInteractionController?
        var didFinish: (() -> Void)?
        func documentInteractionControllerDidDismissOpenInMenu(_ controller: UIDocumentInteractionController) {
            self.controller = nil
            didFinish?()
            didFinish = nil
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }
    func makeUIView(context: Context) -> UIView { UIView() }

    func updateUIView(_ view: UIView, context: Context) {
        let coordinator = context.coordinator
        guard let current = item, coordinator.controller == nil else { return }
        let menu = UIDocumentInteractionController(url: current.url)
        menu.name = current.url.lastPathComponent
        menu.delegate = coordinator
        coordinator.controller = menu
        coordinator.didFinish = { item = nil }
        DispatchQueue.main.async {
            let center = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 1, height: 1)
            guard view.window != nil && menu.presentOpenInMenu(from: center, in: view, animated: true) else {
                coordinator.controller = nil
                coordinator.didFinish = nil
                item = nil
                noApplication = true
                return
            }
        }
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
