import SwiftUI
import UniformTypeIdentifiers
import UIKit

struct ToolScreen: View {
    @ObservedObject var tool: ToolSession
    let switchTool: (DeviceAction) -> Void
    let done: () -> Void
    @State private var destination: DeviceAction?
    @State private var textScale: CGFloat = 1
    @State private var confirm = false
    @State private var hasDraft = false
    @State private var discard = false

    @State private var switching = false
    @State private var history = false
    @State private var importing = false

    var body: some View {
        VStack(spacing: 0) {
            bar
            Divider()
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
                }.padding().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if tool.action == .terminal {
                TerminalScreen(tool: tool, textScale: textScale, hasDraft: $hasDraft)
            } else {
                FileBrowser(tool: tool, importing: $importing, history: $history)
            }
        }
        .background(Color.peerSurface)
        .alert("Discard unsent input and disconnect?", isPresented: $discard) {
            Button("Discard and disconnect", role: .destructive, action: done)
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog(hasDraft ? Text("End this session and discard unsent input?") :
                            Text("Switch tools and end this session?"), isPresented: Binding(
            get: { destination != nil }, set: { if !$0 { destination = nil } }
        ), titleVisibility: .visible, presenting: destination) { action in
            Button(role: hasDraft ? .destructive : nil) { switchTool(action) } label: {
                if hasDraft { Text("Discard and open \(Text(action.title))") }
                else { Text(action.title) }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private var bar: some View {
        HStack(spacing: 6) {
            if tool.ready && !tool.ended {
                Button { switching.toggle() } label: {
                    Image(systemName: switching ? "chevron.left" : "desktopcomputer").frame(width: 44, height: 44)
                }
                .accessibilityLabel("Switch tools")
                Divider().frame(height: 22)
                if switching {
                    ForEach(DeviceAction.allCases.filter { $0 != tool.action }) { action in
                        Button { destination = action } label: {
                            ViewThatFits(in: .horizontal) {
                                Label(action.title, systemImage: action.icon).fixedSize()
                                Image(systemName: action.icon).frame(width: 44, height: 44)
                            }.frame(minHeight: 44)
                        }
                        .accessibilityLabel(Text(action.title))
                        .disabled(tool.transfer != nil)
                    }
                    Spacer(minLength: 0)
                } else if tool.action == .terminal {
                    Button { switching = true } label: {
                        HStack(spacing: 6) {
                            Text(verbatim: "Shell")
                            Image(systemName: "chevron.down").font(.caption)
                        }
                        .padding(.horizontal, 10).frame(minHeight: 44)
                        .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 8))
                    }.accessibilityLabel("Terminal")
                    Spacer(minLength: 0)
                    Button { textScale = max(0.8, textScale - 0.1) } label: {
                        Text(verbatim: "A−").frame(width: 44, height: 44)
                    }.accessibilityLabel("Smaller text").disabled(textScale <= 0.8)
                    Button { textScale = min(1.8, textScale + 0.1) } label: {
                        Text(verbatim: "A+").frame(width: 44, height: 44)
                    }.accessibilityLabel("Larger text").disabled(textScale >= 1.8)
                } else {
                    Text(verbatim: tool.device).font(.subheadline.monospacedDigit()).lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 0)
                    Button { history.toggle() } label: {
                        Image(systemName: history ? "folder" : "clock.arrow.circlepath")
                            .frame(width: 44, height: 44)
                    }.accessibilityLabel(history ? Text("Files") : Text("Transfers"))
                    if tool.folder != nil && !history {
                        Button {
                            if !AppRuntime.offline { importing = true }
                        } label: {
                            Image(systemName: "arrow.up.to.line").frame(width: 44, height: 44)
                                .foregroundStyle(Color.peerOnBlue)
                                .background(Color.peerBlue, in: RoundedRectangle(cornerRadius: 8))
                        }
                        .accessibilityLabel("Upload").disabled(!tool.canBrowse)
                    }
                }
            } else {
                Text(tool.action.title).font(.headline)
                Spacer(minLength: 0)
            }
            Button {
                if tool.transfer != nil { confirm = true }
                else if tool.ready && hasDraft { discard = true }
                else { done() }
            } label: {
                Image(systemName: "power").foregroundStyle(.red).frame(width: 44, height: 44)
            }
            .accessibilityLabel(tool.ready ? Text("Disconnect") : Text("Close"))
            .confirmationDialog("Stop the transfer and disconnect?", isPresented: $confirm, titleVisibility: .visible) {
                Button("Disconnect", role: .destructive, action: done)
            }
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .background(Color.peerSurface)
    }
}

struct TransfersScreen: View {
    var isTab = false
    @Environment(\.colorScheme) private var scheme
    private var lightTab: Bool { isTab && scheme == .light }
    @EnvironmentObject private var session: Session

    var body: some View {
        Group {
            if session.transfers.isEmpty {
                ContentUnavailableView("No completed transfers", systemImage: "arrow.up.arrow.down")
            } else {
                List(session.transfers) { record in
                    HStack(spacing: 14) {
                        Image(systemName: record.upload ? "arrow.up.to.line" : "arrow.down.to.line")
                            .foregroundStyle(Color.peerAction)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: record.name).lineLimit(1).truncationMode(.middle)
                            HStack {
                                Text(verbatim: record.device)
                                Text(record.date, style: .time)
                            }.font(.caption).foregroundStyle(Color.peerMuted)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "checkmark.circle").foregroundStyle(Color.peerSuccess)
                    }.frame(minHeight: 56)
                        .listRowBackground(lightTab ? Color.peerPage : nil)
                }
                .listStyle(.plain)
                .scrollContentBackground(lightTab ? .hidden : .automatic)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .modifier(MainPageBackground(enabled: isTab))
        .navigationTitle("Transfers")
        .toolbar {
            if !session.transfers.isEmpty {
                ToolbarItem(placement: .primaryAction) {
                    Button("Clear") { session.clearTransfers() }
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
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var importing: Bool
    @Binding var history: Bool
    @State private var local = false
    @State private var authorized: URL?
    @State private var choice: TransferChoice?
    @State private var confirmCancel = false

    var body: some View {
        VStack(spacing: 0) {
            if let job = tool.transfer { transfer(job) }
            if !tool.message.isEmpty {
                Label(tool.message, systemImage: "info.circle")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(12)
            }
            if history {
                TransfersScreen()
            } else {
                GeometryReader { proxy in
                    if proxy.size.width >= 610 && !typeSize.isAccessibilitySize {
                        HStack(spacing: 0) {
                            localPane
                            Divider()
                            remotePane
                        }
                    } else {
                        VStack(spacing: 0) {
                            Picker("Files", selection: $local) {
                                Text("This device").tag(true)
                                Text("Remote files").tag(false)
                            }.pickerStyle(.segmented).padding(.horizontal, 14).padding(.vertical, 8)
                            if local { localPane } else { remotePane }
                        }
                    }
                }
            }
        }
        .listStyle(.plain)
        .background(Color.peerBackground)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.data]) { result in
            switch result {
            case .success(let file):
                authorized = file
                if tool.folder != nil { choice = .upload(file) }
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

    private var localPane: some View {
        VStack(spacing: 0) {
            HStack {
                Label("This device", systemImage: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                    .font(.headline).lineLimit(2)
                Spacer()
                Button { if !AppRuntime.offline { importing = true } } label: {
                    Label("Choose a file", systemImage: "folder.badge.plus").frame(minHeight: 44)
                }.disabled(!tool.canBrowse)
            }.padding(.horizontal, 14)
            Divider()
            if let file = authorized {
                Button { choice = .upload(file) } label: {
                    HStack {
                        Image(systemName: "doc")
                        Text(verbatim: file.lastPathComponent).lineLimit(2).truncationMode(.middle)
                        Spacer()
                        Image(systemName: "arrow.up.circle")
                    }
                    .padding(.horizontal, 14).frame(minHeight: 58)
                }.disabled(!tool.canBrowse || tool.folder == nil)
                if tool.folder == nil {
                    Text("Choose a remote folder before uploading.").font(.footnote)
                        .foregroundStyle(Color.peerMuted).padding()
                }
            } else {
                Text("Only files you choose are shown here.").font(.footnote)
                    .foregroundStyle(Color.peerMuted).padding()
            }
            Spacer(minLength: 0)
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var remotePane: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                if let path = tool.folder {
                    Button(action: tool.back) {
                        Image(systemName: "chevron.left").frame(width: 44, height: 44)
                    }.accessibilityLabel("Back")
                    Text(verbatim: path).lineLimit(1).truncationMode(.middle)
                        .font(.footnote.monospaced()).textSelection(.enabled)
                } else {
                    Label("Remote files", systemImage: "desktopcomputer").font(.headline)
                }
                Spacer(minLength: 0)
                Button(action: tool.refresh) {
                    Image(systemName: "arrow.clockwise").frame(width: 44, height: 44)
                }.accessibilityLabel("Refresh")
            }
            .disabled(!tool.canBrowse)
            .padding(.horizontal, 14)
            Divider()
            if tool.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if tool.folder == nil {
                places
            } else {
                listing
            }
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder private var places: some View {
        if tool.places.isEmpty {
            ContentUnavailableView("No locations available", systemImage: "externaldrive.badge.questionmark")
        } else {
            List(tool.places) { place in
                Button { tool.openPlace(place) } label: {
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
                    .listRowBackground(tool.trail.first == place.path ? Color.peerSoft : Color.peerSurface)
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
    let textScale: CGFloat
    // Only expose whether there is unsent input. Private text stays in this view.
    @Binding var hasDraft: Bool
    @State private var draft = ""
    @State private var hidden = false
    @FocusState private var typing: Bool
    @Environment(\.verticalSizeClass) private var heightClass
    @ScaledMetric(relativeTo: .body) private var baseSize: CGFloat = 14
    private var size: CGFloat { baseSize * textScale }

    var body: some View {
        VStack(spacing: 0) {
            display
            if !tool.message.isEmpty {
                Text(verbatim: tool.message).font(.footnote).foregroundStyle(Color.peerMuted).padding(8)
            }
            if heightClass != .compact || !typing { shortcuts }
            Divider()
            HStack(spacing: 8) {
                if heightClass == .compact && typing {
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
                .onChange(of: draft.isEmpty) { _, empty in hasDraft = !empty }
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .font(.body.monospaced()).focused($typing).submitLabel(.send)
                .padding(.horizontal, 10).frame(minHeight: 44)
                .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 8))
                .onSubmit { submit() }
                Button { submit() } label: {
                    Image(systemName: "arrow.turn.down.left").frame(width: 44, height: 44)
                        .foregroundStyle(Color.peerOnBlue)
                        .background(Color.peerBlue, in: RoundedRectangle(cornerRadius: 8))
                }.accessibilityLabel("Send").accessibilityIdentifier("terminal.send")
            }.padding(.horizontal, 10).padding(.vertical, 4)
        }.background(Color.peerSurface).privacySensitive().onDisappear { draft = "" }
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
                        Rectangle().fill(Color.mint).frame(width: cell, height: 2)
                            .offset(x: cell * CGFloat(col), y: font.lineHeight * CGFloat(row + 1) - 2)
                            .allowsHitTesting(false)
                    }
                }
                .frame(minWidth: width, minHeight: height, alignment: .topLeading)
                .padding(10)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Color.terminalBackground)
            .accessibilityIdentifier("terminal.viewport")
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
        key("Esc", "\u{1b}")
        key("Tab", "\t")
        key("Ctrl+C", "\u{03}")
        key("←", "\u{1b}[D")
        key("↑", "\u{1b}[A")
        key("↓", "\u{1b}[B")
        key("→", "\u{1b}[C")
        key("⌫", "\u{7f}")
        key("Ctrl+D", "\u{04}")
    }

    private func key(_ label: String, _ code: String) -> some View {
        Button { submit(code) } label: {
            Text(verbatim: label).font(.subheadline.monospaced().weight(.medium))
                .frame(minWidth: 32, minHeight: 44)
                .padding(.horizontal, 8)
                .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.peerMuted.opacity(0.24)))
        }.buttonStyle(.plain).accessibilityLabel(shortcutName(label))
    }

    private func submit(_ shortcut: String? = nil) {
        let input = TerminalInput(draft: draft, hidden: hidden, shortcut: shortcut)
        let sent = tool.input(input.payload)
        if input.clearsDraft(sent: sent) { draft = "" }
        typing = true
    }
}
