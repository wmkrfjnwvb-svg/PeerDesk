import SwiftUI
import UniformTypeIdentifiers
import UIKit

private extension RemoteEntry.Order {
    var title: LocalizedStringKey {
        switch self {
        case .name: return "Name"
        case .newest: return "Newest first"
        case .largest: return "Largest first"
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
    func details(device: String, folder: String?) -> String {
        var lines = [name]
        if case .download(let entry) = self { lines.append(ToolFiles.size(entry.size)) }
        lines.append(device)
        if let folder { lines.append(folder) }
        return lines.joined(separator: "\n")
    }

    var title: LocalizedStringKey {
        switch self {
        case .upload: return "Upload to this folder?"
        case .download: return "Download this file?"
        }
    }
}

struct FileBrowser: View {
    @ObservedObject var tool: ToolSession
    let split: Bool
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var importing: Bool
    @Binding var history: Bool
    @State private var local = false
    @State private var authorized: URL?
    @State private var choice: TransferChoice?

    @State private var showMessage = false
    @State private var showFolder = false
    @State private var filtering = false
    @State private var query = ""
    @FocusState private var editing: Bool

    private var documentPicker: Binding<Bool> {
        Binding(get: { importing && !AppRuntime.offline }, set: { importing = $0 })
    }

    private func selected(_ file: URL) {
        authorized = file
        if tool.folder != nil { choice = .upload(file) }
    }

    var body: some View {
        GeometryReader { proxy in
            let short = proxy.size.height < 360 || typeSize.isAccessibilitySize
            VStack(spacing: 0) {
                if let job = tool.transfer {
                    TransferStatus(job: job, short: short, wide: proxy.size.width >= 500 && typeSize < .xxLarge,
                                   cancel: tool.cancel)
                        .id(job.id)
                }
                if !tool.message.isEmpty && !editing { ToolNotice(message: tool.message, expanded: $showMessage) }
                if history {
                    TransfersScreen()
                } else {
                    if !split && !filtering {
                        HStack(spacing: 4) {
                            side("This device", onDevice: true)
                            side("Remote files", onDevice: false)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2)
                        Divider()
                    }
                    // Keep each visible pane in the same subtree while rotating
                    // or resizing. An active search keeps its cursor and scroll.
                    HStack(spacing: 0) {
                        if split || (local && !filtering) {
                            localPane.frame(width: split ? min(352, proxy.size.width * 0.38) : nil)
                        }
                        if split { Divider() }
                        if split || !local || filtering { remotePane }
                    }
                }
            }
        }
        .listStyle(.plain)
        .background(Color.peerBackground)
        .onChange(of: tool.folder) { _, _ in
            showFolder = false
            stopFiltering()
            local = false
        }
        .onChange(of: history) { _, _ in editing = false }
        .onChange(of: filtering) { _, active in editing = active }
        .onChange(of: importing) { _, requested in
            #if DEBUG && targetEnvironment(simulator)
            guard requested && AppRuntime.offline else { return }
            importing = false
            if OfflinePeer.preview("TRANSFERS") {
                selected(URL(fileURLWithPath: "/fixture/picked.txt", isDirectory: false))
            }
            #endif
        }
        .fileImporter(isPresented: documentPicker, allowedContentTypes: [.data]) { result in
            switch result {
            case .success(let file): selected(file)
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
            Text(verbatim: item.details(device: tool.device, folder: tool.folder))
        }
        .alert(Text(verbatim: tool.message), isPresented: $showMessage) {
            Button("Done", role: .cancel) { tool.dismissNotice() }
        }
        .sheet(isPresented: $showFolder) { folderDetails }
        .sheet(item: $tool.export, onDismiss: { tool.finishExport(saved: false) }) { item in
            ExportFile(file: item.file) { saved in tool.finishExport(saved: saved) }
                .ignoresSafeArea()
        }
    }

    private func side(_ title: LocalizedStringKey, onDevice: Bool) -> some View {
        let active = local == onDevice
        return Button { local = onDevice } label: {
            Text(title)
                .font(.subheadline.weight(active ? .semibold : .regular))
                .foregroundStyle(active ? Color.peerAction : Color.peerMuted)
                .lineLimit(2).minimumScaleFactor(0.85)
                .frame(maxWidth: .infinity, minHeight: 44)
                .background(active ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                .modifier(SelectionOutline(selected: active))
                .contentShape(Rectangle())
        }
        .accessibilityAddTraits(active ? .isSelected : [])
        .accessibilityIdentifier(onDevice ? "files.local" : "files.remote")
    }

    private var localPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                if split {
                    Label("This device", systemImage: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                        .font(.headline).frame(minHeight: 44)
                    Divider()
                }
                Button { importing = true } label: {
                    Label("Choose a file", systemImage: "folder.badge.plus")
                        .font(.body.weight(.medium))
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(PeerActionStyle(subtle: true))
                .disabled(!tool.canBrowse)
                .accessibilityIdentifier("files.choose")
                if let file = authorized {
                    HStack(spacing: 6) {
                        Label {
                            Text(verbatim: file.lastPathComponent).lineLimit(3).truncationMode(.middle)
                        } icon: { Image(systemName: "doc").foregroundStyle(Color.peerMuted) }
                        Spacer(minLength: 0)
                        Button { authorized = nil } label: {
                            Image(systemName: "xmark.circle").toolGlyph().toolTarget()
                        }
                        .accessibilityLabel("Clear file selection")
                        .disabled(tool.transfer != nil)
                    }
                    if let path = tool.folder {
                        Text(verbatim: path).lineLimit(2).truncationMode(.middle)
                            .font(.footnote.monospaced()).foregroundStyle(Color.peerMuted)
                        Button { choice = .upload(file) } label: {
                            Label("Upload", systemImage: "arrow.up.to.line")
                                .font(.body.weight(.medium))
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(PeerActionStyle())
                        .disabled(!tool.canBrowse)
                        .accessibilityIdentifier("files.uploadSelected")
                    } else {
                        Text("Choose a remote folder before uploading.")
                            .font(.footnote).foregroundStyle(Color.peerMuted)
                        if !split {
                            Button { local = false } label: {
                                Label("Remote files", systemImage: "desktopcomputer").frame(minHeight: 44)
                            }
                        }
                    }
                } else {
                    Text("Only files you choose are shown here.").font(.footnote)
                        .foregroundStyle(Color.peerMuted)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14)
            .padding(.top, split ? 0 : 14).padding(.bottom, 14)
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(Color.peerSurface)
    }

    private var remotePane: some View {
        VStack(spacing: 0) {
            if filtering { filterBar } else { pathBar }
            Divider()
            if tool.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                    .accessibilityLabel("Loading remote files")
            } else if tool.folder == nil {
                places
            } else {
                listing
            }
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var pathBar: some View {
        HStack(spacing: 0) {
            if let path = tool.folder {
                Button(action: tool.back) {
                    Image(systemName: "chevron.backward").toolGlyph().toolTarget()
                }.accessibilityLabel("Back").disabled(!tool.canBrowse)
                Text(verbatim: path).lineLimit(1).truncationMode(.middle)
                    .font(.footnote.monospaced()).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button { showFolder = true } label: {
                    Image(systemName: "chevron.down.circle").toolGlyph().toolTarget()
                }
                .accessibilityLabel("Folder details")
                .accessibilityValue(Text(tool.order.title))
                .accessibilityHint("Sort items or return to a parent folder")
                .accessibilityIdentifier("files.details")
                if !tool.entries.isEmpty {
                    Button {
                        local = false
                        filtering = true
                    } label: {
                        Image(systemName: "magnifyingglass").toolGlyph().toolTarget()
                    }
                    .accessibilityLabel("Filter by name")
                    .accessibilityIdentifier("files.filter")
                    .disabled(!tool.canBrowse)
                }
            } else {
                let heading: LocalizedStringKey = split ? "Remote files" : "Locations"
                Label(heading, systemImage: "desktopcomputer")
                    .font(.headline).lineLimit(2).padding(.leading, 10)
                Spacer(minLength: 0)
            }
            Button(action: tool.refresh) {
                Image(systemName: "arrow.clockwise").toolGlyph().toolTarget()
            }.accessibilityLabel("Refresh").disabled(!tool.canBrowse)
        }
        .padding(.horizontal, 4)
        .background(Color.peerSurface)
    }

    /// Keep the current order visible without displacing the breadcrumb list.
    private var sortMenu: some View {
        Menu {
            ForEach(RemoteEntry.Order.allCases, id: \.self) { order in
                Button { tool.sort(by: order) } label: {
                    if tool.order == order { Label(order.title, systemImage: "checkmark") }
                    else { Text(order.title) }
                }
                .accessibilityAddTraits(tool.order == order ? .isSelected : [])
            }
        } label: {
            HStack(spacing: 8) {
                Text("Sort by").foregroundStyle(Color.primary)
                Spacer(minLength: 0)
                Text(tool.order.title).multilineTextAlignment(.trailing)
                Image(systemName: "chevron.up.chevron.down").font(.footnote)
            }
            .frame(minHeight: 44).contentShape(Rectangle())
        }
        .accessibilityLabel("Sort by")
        .accessibilityValue(Text(tool.order.title))
        .accessibilityIdentifier("files.sort")
    }

    private var folderDetails: some View {
        let trail = tool.trail
        return NavigationStack {
            List {
                if let path = trail.last {
                    Text(verbatim: path).font(.body.monospaced()).textSelection(.enabled)
                }
                sortMenu
                Section("Go to") {
                    ForEach(trail.indices.reversed(), id: \.self) { depth in
                        Button {
                            showFolder = false
                            tool.returnTo(depth: depth)
                        } label: {
                            HStack(spacing: 12) {
                                if depth == 0 {
                                    Label("Remote files", systemImage: "desktopcomputer")
                                } else {
                                    Label {
                                        Text(verbatim: trail[depth - 1])
                                            .lineLimit(2).truncationMode(.middle)
                                    } icon: { Image(systemName: "folder") }
                                }
                                Spacer(minLength: 0)
                                Image(systemName: "chevron.forward").font(.caption)
                                    .foregroundStyle(Color.peerMuted)
                            }
                            .frame(minHeight: 44)
                        }
                        .accessibilityIdentifier("files.ancestor." + String(depth))
                        .disabled(!tool.canBrowse)
                    }
                }
            }
            .navigationTitle("Folder details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { showFolder = false }
                }
            }
        }
        .modifier(PrivacyCover())
        .presentationDetents([.medium, .large])
    }

    private var filterBar: some View {
        HStack(spacing: 4) {
            Image(systemName: "magnifyingglass").foregroundStyle(Color.peerMuted).accessibilityHidden(true)
            TextField("Filter by name", text: $query)
                .focused($editing)
                .frame(minHeight: 44)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .submitLabel(.done)
                .onSubmit { editing = false }
                .accessibilityIdentifier("files.query")
            if !query.isEmpty {
                Button { query = "" } label: {
                    Image(systemName: "xmark.circle.fill").toolGlyph().toolTarget()
                }.foregroundStyle(Color.peerMuted).accessibilityLabel("Clear search")
            }
            Button(action: stopFiltering) { Text("Done").frame(minWidth: 44, minHeight: 44) }
                .accessibilityIdentifier("files.closeFilter")
        }
        .padding(.horizontal, 12)
        .background(Color.peerSurface)
    }

    private func stopFiltering() {
        editing = false
        query = ""
        filtering = false
    }

    @ViewBuilder private var places: some View {
        if tool.places.isEmpty {
            FileEmptyState(title: "No locations available", icon: "externaldrive.badge.questionmark")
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
                }
                .buttonStyle(.plain).disabled(!tool.canBrowse)
                .accessibilityLabel(Text(verbatim: place.label))
                .accessibilityValue(Text(verbatim: place.path))
                .accessibilityIdentifier("files.place")
                .listRowBackground(Color.peerSurface)
            }
            .scrollContentBackground(.hidden)
        }
    }

    @ViewBuilder private var listing: some View {
        let entries = RemoteEntry.matching(query, in: tool.entries)
        if entries.isEmpty && !tool.truncated {
            if tool.entries.isEmpty {
                FileEmptyState(title: "Empty folder", icon: "folder")
            } else {
                FileEmptyState(title: "No matching files or folders", icon: "magnifyingglass")
            }
        } else if let folder = tool.folder {
            List {
                if tool.truncated {
                    Label("Only part of this folder is shown.", systemImage: "info.circle")
                        .font(.footnote).foregroundStyle(Color.peerMuted)
                    if entries.isEmpty && !query.isEmpty {
                        Text("No matching files or folders").font(.subheadline)
                    }
                }
                ForEach(entries) { entry in
                    let info = metadata(entry)
                    Button {
                        editing = false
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
                                if !info.isEmpty {
                                    Text(verbatim: info).font(.caption.monospacedDigit())
                                        .foregroundStyle(Color.peerMuted)
                                }
                            }
                            Spacer(minLength: 0)
                            Image(systemName: entry.dir ? "chevron.right" : "arrow.down.circle")
                                .foregroundStyle(entry.dir ? Color.peerMuted : Color.peerAction)
                        }.frame(minHeight: 44).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).disabled(!tool.canBrowse || !ToolFiles.valid(entry.name))
                    .accessibilityLabel(Text(verbatim: entry.name))
                    .accessibilityValue(Text(verbatim: info))
                    .accessibilityIdentifier(entry.dir ? "files.folder" : "files.download")
                    .accessibilityHint(entry.dir ? Text("Open folder") : Text("Download"))
                    .listRowBackground(Color.peerSurface)
                }
            }
            .scrollContentBackground(.hidden)
            .scrollDismissesKeyboard(.interactively)
            .id(folder).id(tool.order)
        }
    }

    private func metadata(_ entry: RemoteEntry) -> String {
        var values: [String] = []
        if !entry.dir { values.append(ToolFiles.size(entry.size)) }
        if let date = entry.modificationDate { values.append(date.formatted(date: .numeric, time: .shortened)) }
        return values.joined(separator: " · ")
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
