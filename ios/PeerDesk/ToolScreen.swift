import SwiftUI
import UniformTypeIdentifiers
import UIKit

struct ToolScreen: View {
    @ObservedObject var tool: ToolSession
    let done: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var confirm = false

    var body: some View {
        NavigationStack {
            Group {
                if tool.ended {
                    ContentUnavailableView {
                        Label("Session ended", systemImage: "network.slash")
                    } description: {
                        Text(verbatim: tool.message)
                    } actions: {
                        Button("Done", action: done).buttonStyle(PeerActionStyle())
                    }
                } else if !tool.ready {
                    VStack(spacing: 18) {
                        DevicePair()
                        ProgressView("Connecting…")
                        Text(verbatim: tool.device).monospacedDigit().foregroundStyle(Color.peerMuted)
                        if !tool.message.isEmpty { Text(verbatim: tool.message).font(.footnote) }
                    }.padding()
                } else if tool.action == .terminal {
                    TerminalScreen(tool: tool)
                } else {
                    FileBrowser(tool: tool)
                }
            }
            .navigationTitle(tool.action.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button {
                        if tool.transfer != nil { confirm = true }
                        else { done() }
                    } label: {
                        if typeSize.isAccessibilitySize {
                            Image(systemName: "xmark.circle")
                                .accessibilityLabel(tool.ready ? Text("Disconnect") : Text("Close"))
                        } else if tool.ready { Text("Disconnect") }
                        else { Text("Close") }
                    }
                    .confirmationDialog("Stop the transfer and disconnect?", isPresented: $confirm, titleVisibility: .visible) {
                        Button("Disconnect", role: .destructive, action: done)
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    Text(verbatim: tool.device).font(.footnote.monospacedDigit()).foregroundStyle(Color.peerMuted)
                }
            }
        }
    }
}

private enum TransferChoice {
    case upload(URL)
    case download(RemoteEntry)
    var name: String {
        switch self {
        case .upload(let file): return file.lastPathComponent
        case .download(let entry): return entry.name
        }
    }
    var title: LocalizedStringKey {
        switch self {
        case .upload: return "Upload to this folder?"
        case .download: return "Download this file?"
        }
    }
}

private struct FileBrowser: View {
    @ObservedObject var tool: ToolSession
    @State private var importing = false
    @State private var choice: TransferChoice?
    @State private var confirmCancel = false

    var body: some View {
        VStack(spacing: 0) {
            actions
            Divider()
            if let job = tool.transfer { transfer(job) }
            if !tool.message.isEmpty {
                Label(tool.message, systemImage: "info.circle")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(12)
            }
            if tool.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if tool.folder == nil {
                places
            } else {
                listing
            }
        }
        .background(Color.peerBackground)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            switch result {
            case .success(let file): choice = .upload(file)
            case .failure(let error):
                if (error as NSError).code != NSUserCancelledError { tool.pickerFailed() }
            }
        }
        .alert(choice?.title ?? "Files", isPresented: Binding(
            get: { choice != nil }, set: { if !$0 { choice = nil } }
        ), presenting: choice) { item in
            switch item {
            case .upload(let file): Button("Upload") { tool.upload(file) }
            case .download(let entry): Button("Download") { tool.download(entry) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { item in
            Text(verbatim: item.name + "\n" + (tool.folder ?? ""))
        }
        .sheet(item: $tool.export, onDismiss: { tool.finishExport(saved: false) }) { item in
            ExportFile(file: item.file) { saved in tool.finishExport(saved: saved) }
                .ignoresSafeArea()
        }
    }

    private var actions: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                if tool.folder != nil {
                    Button(action: tool.back) {
                        Image(systemName: "chevron.left").frame(width: 44, height: 44)
                    }.accessibilityLabel("Back")
                } else {
                    Text("Remote files").font(.headline)
                }
                Spacer(minLength: 0)
                Button(action: tool.refresh) {
                    Image(systemName: "arrow.clockwise").frame(width: 44, height: 44)
                }.accessibilityLabel("Refresh")
                if tool.folder != nil {
                    Button { if !AppRuntime.offline { importing = true } } label: {
                        Label("Upload", systemImage: "square.and.arrow.up").frame(minHeight: 30)
                    }.buttonStyle(PeerActionStyle())
                }
            }
            if let path = tool.folder {
                Text(verbatim: path).lineLimit(2).truncationMode(.middle)
                    .font(.footnote.monospaced()).foregroundStyle(Color.peerMuted).textSelection(.enabled)
            }
        }
        .disabled(!tool.canBrowse)
        .padding(.horizontal, 16).padding(.vertical, 10)
        .background(Color.peerSurface)
    }

    @ViewBuilder private var places: some View {
        if tool.places.isEmpty {
            ContentUnavailableView("No locations available", systemImage: "externaldrive.badge.questionmark")
        } else {
            List(tool.places) { place in
                Button { tool.enter(place.path) } label: {
                    HStack(spacing: 12) {
                        Image(systemName: "externaldrive").foregroundStyle(.tint)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: place.label).font(.headline)
                            Text(verbatim: place.path).font(.caption).foregroundStyle(Color.peerMuted)
                                .lineLimit(1).truncationMode(.middle)
                        }
                        Spacer()
                        Image(systemName: "chevron.right").font(.footnote).foregroundStyle(Color.peerMuted)
                    }.frame(minHeight: 50).contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityIdentifier("files.place")
            }.disabled(!tool.canBrowse)
        }
    }

    @ViewBuilder private var listing: some View {
        if tool.entries.isEmpty && !tool.truncated {
            ContentUnavailableView("Empty folder", systemImage: "folder")
        } else if let folder = tool.folder {
            List {
                ForEach(tool.entries) { entry in
                    Button {
                        if entry.dir, let path = ToolFiles.child(entry.name, in: folder) {
                            tool.enter(path)
                        } else if !entry.dir {
                            choice = .download(entry)
                        }
                    } label: {
                        HStack(spacing: 12) {
                            Image(systemName: entry.dir ? "folder.fill" : "doc")
                                .foregroundStyle(entry.dir ? Color.peerAction : Color.peerMuted)
                                .frame(width: 26)
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: entry.name).lineLimit(2).truncationMode(.middle)
                                if !entry.dir {
                                    Text(verbatim: ToolFiles.size(entry.size)).font(.caption).foregroundStyle(Color.peerMuted)
                                }
                            }
                            Spacer(minLength: 0)
                            Image(systemName: entry.dir ? "chevron.right" : "arrow.down.circle")
                                .foregroundStyle(entry.dir ? Color.peerMuted : Color.peerAction)
                        }.frame(minHeight: 44).contentShape(Rectangle())
                    }.buttonStyle(.plain).disabled(!ToolFiles.valid(entry.name))
                        .accessibilityIdentifier(entry.dir ? "files.folder" : "files.download")
                        .accessibilityHint(entry.dir ? Text("Open folder") : Text("Download"))
                }
                if tool.truncated {
                    Text("Only part of this folder is shown.").font(.footnote).foregroundStyle(Color.peerMuted)
                }
            }.disabled(!tool.canBrowse)
        }
    }

    private func transfer(_ job: ToolTransfer) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    switch job.phase {
                    case .preparing: Text("Preparing file…").font(.headline)
                    case .sending: Text("Uploading…").font(.headline)
                    case .receiving: Text("Downloading…").font(.headline)
                    case .saving: Text("Choose where to save").font(.headline)
                    case .cancelling: Text("Cancelling…").font(.headline)
                    }
                    Text(verbatim: job.name).font(.subheadline).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                if job.phase != .saving && job.phase != .cancelling {
                    Button { confirmCancel = true } label: {
                        Text("Cancel").frame(minWidth: 44, minHeight: 44)
                    }
                    .confirmationDialog("Cancel this transfer?", isPresented: $confirmCancel,
                                        titleVisibility: .visible) {
                        Button("Cancel transfer", role: .destructive) { tool.cancel() }
                        Button("Continue transfer", role: .cancel) {}
                    } message: { Text(verbatim: job.name) }
                }
            }
            if job.total > 0 {
                ProgressView(value: Double(min(job.done, job.total)), total: Double(job.total))
                Text(verbatim: ToolFiles.size(job.done) + " / " + ToolFiles.size(job.total))
                    .font(.footnote.monospacedDigit()).foregroundStyle(Color.peerMuted)
            } else {
                ProgressView()
            }
        }.padding(16).background(Color.peerSoft)
    }
}

private struct ExportFile: UIViewControllerRepresentable {
    let file: URL
    let complete: (Bool) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(complete) }

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        let complete: (Bool) -> Void
        init(_ complete: @escaping (Bool) -> Void) { self.complete = complete }
        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { complete(false) }
        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            complete(!urls.isEmpty)
        }
    }
}

private struct TerminalScreen: View {
    @ObservedObject var tool: ToolSession
    @State private var draft = ""
    @State private var hidden = false
    @FocusState private var typing: Bool
    @Environment(\.verticalSizeClass) private var heightClass
    @ScaledMetric(relativeTo: .body) private var size: CGFloat = 14

    var body: some View {
        VStack(spacing: 0) {
            display
            if !tool.message.isEmpty {
                Text(verbatim: tool.message).font(.footnote).foregroundStyle(Color.peerMuted).padding(8)
            }
            if heightClass != .compact { shortcuts }
            Divider()
            HStack(spacing: 8) {
                if heightClass == .compact {
                    Menu {
                        if typing { Button("Hide keyboard") { typing = false } }
                        keyButtons
                    } label: {
                        Image(systemName: "keyboard").frame(width: 44, height: 44)
                    }.accessibilityLabel("Keyboard shortcuts")
                }
                Button { hidden.toggle() } label: {
                    Image(systemName: hidden ? "lock.fill" : "lock.open").frame(width: 44, height: 44)
                }.accessibilityLabel(hidden ? Text("Show input") : Text("Hide input"))
                Group {
                    if hidden { SecureField("Hidden input", text: $draft) }
                    else { TextField("Command or input", text: $draft) }
                }
                .accessibilityIdentifier("terminal.input")
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .font(.body.monospaced()).focused($typing).submitLabel(.send)
                .frame(minHeight: 44)
                .onSubmit { submit() }
                Button { submit() } label: {
                    Image(systemName: "arrow.turn.down.left").frame(width: 44, height: 44)
                        .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 12))
                }.accessibilityLabel("Send").accessibilityIdentifier("terminal.send")
            }.padding(.horizontal, 10).padding(.vertical, 8)
        }.privacySensitive().onDisappear { draft = "" }
    }

    private var display: some View {
        GeometryReader { geometry in
            let font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
            let cell = ("M" as NSString).size(withAttributes: [.font: font]).width
            let width = max(1, geometry.size.width - 20)
            let height = max(1, geometry.size.height - 20)
            ScrollView([.horizontal, .vertical]) {
                ZStack(alignment: .topLeading) {
                    Text(verbatim: tool.screen?.text ?? "")
                        .font(.system(size: size, design: .monospaced))
                        .fixedSize().foregroundStyle(Color.terminalInk).textSelection(.enabled)
                    if let frame = tool.screen, frame.cursorVisible == true, let col = frame.cursorCol,
                       let row = frame.cursorRow, (0..<frame.cols).contains(col), (0..<frame.rows).contains(row) {
                        Rectangle().fill(Color.peerBlue).frame(width: cell, height: 2)
                            .offset(x: cell * CGFloat(col), y: font.lineHeight * CGFloat(row + 1) - 2)
                            .allowsHitTesting(false)
                    }
                }
                .frame(minWidth: width, minHeight: height, alignment: .topLeading)
                .padding(10)
            }
            .background(Color.terminalBackground)
            .onChange(of: CGSize(width: width / cell, height: height / font.lineHeight),
                      initial: true) { _, cells in
                tool.resize(columns: Int(cells.width), rows: Int(cells.height))
            }
        }
    }

    private var shortcuts: some View {
        HStack(spacing: 4) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) { keyButtons }
            }
            if typing {
                Button { typing = false } label: {
                    Image(systemName: "keyboard.chevron.compact.down").frame(width: 44, height: 44)
                }.accessibilityLabel("Hide keyboard")
            }
        }.padding(.horizontal, 12).padding(.vertical, 6)
    }

    @ViewBuilder private var keyButtons: some View {
        key("Ctrl+C", "\u{03}")
        key("Esc", "\u{1b}")
        key("Tab", "\t")
        key("↑", "\u{1b}[A")
        key("↓", "\u{1b}[B")
        key("←", "\u{1b}[D")
        key("→", "\u{1b}[C")
        key("⌫", "\u{7f}")
        key("Ctrl+D", "\u{04}")
    }

    private func key(_ label: String, _ code: String) -> some View {
        Button { submit(code) } label: {
            Text(verbatim: label).font(.subheadline.monospaced().weight(.medium))
                .frame(minWidth: 32, minHeight: 44)
                .padding(.horizontal, 8)
                .background(.secondary.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
        }.buttonStyle(.plain).accessibilityLabel(shortcutName(label))
    }

    private func submit(_ shortcut: String? = nil) {
        let input = TerminalInput(draft: draft, hidden: hidden, shortcut: shortcut)
        let sent = tool.input(input.payload)
        if input.clearsDraft(sent: sent) { draft = "" }
        typing = true
    }
}
