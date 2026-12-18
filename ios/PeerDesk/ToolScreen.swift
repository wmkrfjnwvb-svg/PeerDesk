import SwiftUI
import UniformTypeIdentifiers
import UIKit

struct ToolScreen: View {
    @ObservedObject var tool: ToolSession
    let done: () -> Void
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
                        Button("Done", action: done).buttonStyle(.borderedProminent)
                    }
                } else if !tool.ready {
                    VStack(spacing: 18) {
                        DevicePair()
                        ProgressView("Connecting…")
                        Text(verbatim: tool.device).monospacedDigit().foregroundStyle(.secondary)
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
                        if tool.ready { Text("Disconnect") } else { Text("Close") }
                    }
                    .confirmationDialog("Stop the transfer and disconnect?", isPresented: $confirm) {
                        Button("Disconnect", role: .destructive, action: done)
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    Text(verbatim: tool.device).font(.footnote.monospacedDigit()).foregroundStyle(.secondary)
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

    var body: some View {
        VStack(spacing: 0) {
            actions
            Divider()
            if let job = tool.transfer { transfer(job) }
            if !tool.message.isEmpty {
                Label(tool.message, systemImage: "info.circle")
                    .font(.footnote).foregroundStyle(.secondary)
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
        .background(Color(uiColor: .systemGroupedBackground))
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
                }
                Text("Remote files").font(.headline)
                Spacer(minLength: 0)
                Button(action: tool.refresh) {
                    Image(systemName: "arrow.clockwise").frame(width: 44, height: 44)
                }.accessibilityLabel("Refresh")
                if tool.folder != nil {
                    Button { importing = true } label: {
                        Label("Upload", systemImage: "square.and.arrow.up").frame(minHeight: 30)
                    }.buttonStyle(.borderedProminent)
                }
            }
            if let path = tool.folder {
                Text(verbatim: path).lineLimit(2).truncationMode(.middle)
                    .font(.footnote.monospaced()).foregroundStyle(.secondary).textSelection(.enabled)
            }
        }
        .disabled(!tool.canBrowse)
        .padding(.horizontal, 16).padding(.vertical, 10)
        .background(Color(uiColor: .systemBackground))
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
                            Text(verbatim: place.path).font(.caption).foregroundStyle(.secondary)
                                .lineLimit(1).truncationMode(.middle)
                        }
                        Spacer()
                        Image(systemName: "chevron.right").font(.footnote).foregroundStyle(.secondary)
                    }.frame(minHeight: 50).contentShape(Rectangle())
                }.buttonStyle(.plain)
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
                                .foregroundStyle(entry.dir ? Color.accentColor : Color.secondary)
                                .frame(width: 26)
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: entry.name).lineLimit(2).truncationMode(.middle)
                                if !entry.dir {
                                    Text(verbatim: ToolFiles.size(entry.size)).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer(minLength: 0)
                            Image(systemName: entry.dir ? "chevron.right" : "arrow.down.circle")
                                .foregroundStyle(entry.dir ? Color.secondary : Color.accentColor)
                        }.frame(minHeight: 44).contentShape(Rectangle())
                    }.buttonStyle(.plain).disabled(!ToolFiles.valid(entry.name))
                }
                if tool.truncated {
                    Text("Only part of this folder is shown.").font(.footnote).foregroundStyle(.secondary)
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
                    Button("Cancel", action: tool.cancel).frame(minHeight: 44)
                }
            }
            if job.total > 0 {
                ProgressView(value: Double(min(job.done, job.total)), total: Double(job.total))
                Text(verbatim: ToolFiles.size(job.done) + " / " + ToolFiles.size(job.total))
                    .font(.footnote.monospacedDigit()).foregroundStyle(.secondary)
            } else {
                ProgressView()
            }
        }.padding(16).background(.blue.opacity(0.08))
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
    private let size: CGFloat = 14

    var body: some View {
        VStack(spacing: 0) {
            display
            if !tool.message.isEmpty {
                Text(verbatim: tool.message).font(.footnote).foregroundStyle(.secondary).padding(8)
            }
            shortcuts
            Divider()
            HStack(spacing: 8) {
                Button { hidden.toggle() } label: {
                    Image(systemName: hidden ? "lock.fill" : "lock.open").frame(width: 40, height: 44)
                }.accessibilityLabel(hidden ? Text("Show input") : Text("Hide input"))
                Group {
                    if hidden { SecureField("Hidden input", text: $draft) }
                    else { TextField("Command or input", text: $draft) }
                }
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .font(.body.monospaced()).focused($typing).submitLabel(.send)
                .onSubmit { submit("\r") }
                Button { submit("\r") } label: {
                    Image(systemName: "arrow.turn.down.left").frame(width: 44, height: 44)
                        .background(.blue.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))
                }.accessibilityLabel("Send")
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
                        .fixedSize().foregroundStyle(.white).textSelection(.enabled)
                    if let frame = tool.screen, frame.cursorVisible == true, let col = frame.cursorCol,
                       let row = frame.cursorRow, (0..<frame.cols).contains(col), (0..<frame.rows).contains(row) {
                        Rectangle().fill(Color.cyan.opacity(0.65)).frame(width: cell, height: 2)
                            .offset(x: cell * CGFloat(col), y: font.lineHeight * CGFloat(row + 1) - 2)
                            .allowsHitTesting(false)
                    }
                }
                .frame(minWidth: width, minHeight: height, alignment: .topLeading)
                .padding(10)
            }
            .background(Color(red: 0.055, green: 0.08, blue: 0.125))
            .onChange(of: geometry.size, initial: true) { _, _ in
                tool.resize(columns: Int(width / cell), rows: Int(height / font.lineHeight))
            }
        }
    }

    private var shortcuts: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                key("Ctrl+C", "\u{03}", flush: false)
                key("Esc", "\u{1b}", flush: false)
                key("Tab", "\t")
                key("↑", "\u{1b}[A")
                key("↓", "\u{1b}[B")
                key("←", "\u{1b}[D")
                key("→", "\u{1b}[C")
                key("⌫", "\u{7f}")
                key("Ctrl+D", "\u{04}")
            }.padding(.horizontal, 12).padding(.vertical, 6)
        }
    }

    private func key(_ label: String, _ code: String, flush: Bool = true) -> some View {
        Button { submit(code, flush: flush) } label: {
            Text(verbatim: label).font(.subheadline.monospaced().weight(.medium))
                .frame(minWidth: 32, minHeight: 40)
                .padding(.horizontal, 8)
                .background(.secondary.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
        }.buttonStyle(.plain)
    }

    private func submit(_ suffix: String, flush: Bool = true) {
        guard tool.input((flush ? draft : "") + suffix) else { return }
        draft = ""
        typing = true
    }
}
