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
    @Binding var selecting: Bool
    @State private var markedName: String?
    @State private var creatingIn: String?
    @State private var folderName = ""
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
                        .padding(3)
                        .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 9))
                        .padding(.horizontal, 14).padding(.vertical, 4)
                    }
                    // Keep each visible pane in the same subtree while rotating
                    // or resizing. An active search keeps its cursor and scroll.
                    HStack(spacing: 0) {
                        if split || (local && !filtering) {
                            localPane.frame(width: split ? floor((proxy.size.width - 1) / 2) : nil)
                        }
                        if split { Divider() }
                        if split || !local || filtering { remotePane }
                    }
                    if tool.folder != nil && (split || !local) && !filtering &&
                        tool.transfer == nil && proxy.size.height >= 228 {
                        if !split && !selecting && proxy.size.height >= 460 && !typeSize.isAccessibilitySize {
                            Text("Only the file you choose will be shared.")
                                .font(.footnote).foregroundStyle(Color.peerMuted)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, 14).padding(.vertical, 6)
                        }
                        fileActions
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
            selecting = false
        }
        .onChange(of: selecting) { _, active in
            if active { local = false; stopFiltering() }
            else { markedName = nil }
        }
        .onChange(of: tool.loading) { _, loading in if loading { selecting = false } }
        .onChange(of: tool.transfer?.id) { _, active in if active != nil { selecting = false } }
        .onChange(of: local) { _, showLocal in if showLocal { selecting = false } }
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
        .alert("New folder", isPresented: Binding(
            get: { creatingIn != nil }, set: { if !$0 { creatingIn = nil } }
        ), presenting: creatingIn) { path in
            TextField("Folder name", text: $folderName)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            Button("Create") { tool.createFolder(folderName, in: path) }
                .disabled(!tool.canBrowse || path != tool.folder ||
                          !ToolFiles.validFolderName(folderName, in: tool.entries))
            Button("Cancel", role: .cancel) {}
        } message: { path in
            Text(verbatim: path)
        }
        .sheet(isPresented: $showFolder) { folderDetails }
        .sheet(item: $tool.export, onDismiss: { tool.finishExport(saved: false) }) { item in
            ExportFile(file: item.file) { destination in
                tool.finishExport(saved: destination != nil, destination: destination)
            }
            .ignoresSafeArea()
        }
    }

    private func side(_ title: LocalizedStringKey, onDevice: Bool) -> some View {
        let active = local == onDevice
        return Button { local = onDevice } label: {
            HStack(spacing: 3) {
                Text(title)
                if !onDevice && typeSize < .xxLarge {
                    Text(verbatim: "· " + tool.device).truncationMode(.middle)
                }
            }
            .font(.subheadline.weight(active ? .semibold : .regular))
            .foregroundStyle(active ? Color.peerAction : Color.peerMuted)
            .lineLimit(1).minimumScaleFactor(0.78)
            .frame(maxWidth: .infinity, minHeight: 44)
            .background {
                if active {
                    RoundedRectangle(cornerRadius: 7).fill(Color.peerSurface)
                        .shadow(color: .black.opacity(0.11), radius: 2, y: 1)
                }
            }
            .modifier(SelectionOutline(selected: active))
            .contentShape(Rectangle())
        }
        .accessibilityAddTraits(active ? .isSelected : [])
        .accessibilityIdentifier(onDevice ? "files.local" : "files.remote")
    }

    private var fileActions: some View {
        HStack(spacing: 10) {
            if selecting {
                let marked = tool.entries.first { $0.name == markedName && !$0.dir }
                Text(verbatim: marked?.name ?? String(localized: "Select a file"))
                    .font(.footnote).foregroundStyle(Color.peerMuted)
                    .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
                Button {
                    if let marked { choice = .download(marked) }
                } label: { Label("Download", systemImage: "arrow.down") }
                .buttonStyle(PeerActionStyle())
                .disabled(marked == nil || !tool.canBrowse)
                .accessibilityIdentifier("files.downloadSelected")
            } else {
                Button {
                    folderName = ""
                    creatingIn = tool.folder
                } label: {
                    Label("New folder", systemImage: "folder.badge.plus")
                        .font(.subheadline.weight(.medium)).lineLimit(1)
                        .foregroundStyle(Color.peerInk)
                        .padding(.horizontal, 9).frame(minHeight: 44)
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.peerLine))
                }
                .disabled(!tool.canBrowse || AppRuntime.offline)
                .accessibilityLabel("New folder")
                .accessibilityIdentifier("files.create")
                Spacer(minLength: 0)
                Button { importing = true } label: {
                    Label("Upload", systemImage: "arrow.up").font(.subheadline.weight(.semibold)).lineLimit(1)
                }
                .accessibilityLabel("Upload")
                .accessibilityHint("Files only shares the item you select. Confirm before uploading.")
                .buttonStyle(PeerActionStyle())
                .disabled(!tool.canBrowse)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 7)
        .overlay(alignment: .top) { Divider() }
    }

    private var localPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                if split {
                    Label("This device", systemImage: UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone")
                        .font(.headline).frame(minHeight: 44)
                    Divider()
                }
                Text("Files only shares the item you select. Confirm before uploading.")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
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
            if split && !filtering {
                HStack(spacing: 8) {
                    Image(systemName: "desktopcomputer")
                    Text(verbatim: tool.device).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 0)
                }
                .font(.headline).padding(.horizontal, 14).frame(height: 44)
                .overlay(alignment: .top) { Color.peerAction.frame(height: 2) }
            }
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
                    Image(systemName: "arrow.up").toolGlyph().toolTarget()
                }.accessibilityLabel("Back").disabled(!tool.canBrowse)
                Button { showFolder = true } label: {
                    Image(systemName: "folder").toolGlyph().toolTarget()
                }
                .accessibilityLabel("Folder details")
                .accessibilityValue(Text(tool.order.title))
                .accessibilityHint("Sort items or return to a parent folder")
                .accessibilityIdentifier("files.details")
                breadcrumbs(path)
                if !tool.entries.isEmpty {
                    Button {
                        local = false
                        selecting = false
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
        .foregroundStyle(Color.peerMuted)
        .background(Color.peerSurface)
    }

    /// Display only visited ancestors. A label never becomes a path used
    /// for navigation, even for a remote filesystem with different separators.
    private func breadcrumbs(_ path: String) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 5) {
                ForEach(tool.trail.indices, id: \.self) { index in
                    let location = tool.trail[index]
                    let segments = location.split(whereSeparator: { $0 == "/" || $0 == "\\" })
                    let name = index == 0 ? location : segments.last.map(String.init) ?? location
                    if index > 0 {
                        Image(systemName: "chevron.right").font(.caption2).foregroundStyle(Color.peerMuted)
                    }
                    if index + 1 == tool.trail.count {
                        Text(verbatim: name).fontWeight(.semibold).foregroundStyle(Color.peerInk)
                    } else {
                        Button { tool.returnTo(depth: index + 1) } label: {
                            Text(verbatim: name).frame(minWidth: 36, minHeight: 44)
                        }.disabled(!tool.canBrowse)
                    }
                }
            }.font(.footnote).frame(minHeight: 44)
        }
        .id(path)
        .defaultScrollAnchor(.trailing)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .frame(maxWidth: .infinity, alignment: .leading)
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
                    entryRow(entry, folder: folder)
                        .listRowBackground(selecting && markedName == entry.name ? Color.peerSoft : Color.peerSurface)
                        .listRowInsets(EdgeInsets(top: 2, leading: 16, bottom: 2, trailing: 8))
                }
            }
            .scrollContentBackground(.hidden)
            .scrollDismissesKeyboard(.interactively)
            .id(folder).id(tool.order)
        }
    }

    private func activate(_ entry: RemoteEntry, folder: String) {
        editing = false
        if entry.dir {
            if let path = ToolFiles.child(entry.name, in: folder) { tool.enter(path) }
        } else if selecting {
            markedName = markedName == entry.name ? nil : entry.name
        } else { choice = .download(entry) }
    }

    private func fileIcon(_ entry: RemoteEntry) -> (String, Color) {
        if entry.dir { return ("folder.fill", .peerAction) }
        switch (entry.name as NSString).pathExtension.lowercased() {
        case "pdf": return ("doc.text", .peerDanger)
        case "png", "jpg", "jpeg", "heic", "gif": return ("photo", .peerMedia)
        case "mov", "mp4", "webm", "mkv": return ("play.rectangle", .peerMedia)
        case "zip", "gz", "7z", "tar", "xz", "rar": return ("doc.zipper", .peerWarning)
        case "xls", "xlsx", "ods", "csv": return ("tablecells", .peerSuccess)
        case "doc", "docx", "odt": return ("doc.text", .peerAction)
        default: return ("doc", .peerMuted)
        }
    }

    private func entryRow(_ entry: RemoteEntry, folder: String) -> some View {
        let info = metadata(entry)
        let icon = fileIcon(entry)
        let valid = tool.canBrowse && ToolFiles.valid(entry.name)
        return HStack(spacing: 4) {
            Button { activate(entry, folder: folder) } label: {
                HStack(spacing: 12) {
                    if selecting && !entry.dir {
                        Image(systemName: markedName == entry.name ? "checkmark.square.fill" : "square")
                            .foregroundStyle(markedName == entry.name ? Color.peerAction : Color.peerMuted)
                    }
                    if entry.dir {
                        Image(systemName: icon.0).font(.title2).foregroundStyle(icon.1.gradient)
                            .frame(width: 30, height: 34).accessibilityHidden(true)
                    } else {
                        Image(systemName: icon.0).font(.body).foregroundStyle(icon.1)
                            .frame(width: 30, height: 34)
                            .background(icon.1.opacity(0.10), in: RoundedRectangle(cornerRadius: 7))
                            .accessibilityHidden(true)
                    }
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: entry.name).font(.subheadline).foregroundStyle(Color.peerInk)
                            .lineLimit(2).truncationMode(.middle)
                        if !info.isEmpty {
                            Text(verbatim: info).font(.caption.monospacedDigit())
                                .foregroundStyle(Color.peerMuted)
                        }
                    }
                    Spacer(minLength: 0)
                }.frame(minHeight: 54).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(Text(verbatim: entry.name))
            .accessibilityValue(Text(verbatim: info))
            .accessibilityIdentifier(entry.dir ? "files.folder" : "files.download")
            .accessibilityAddTraits(selecting && markedName == entry.name ? .isSelected : [])
            .accessibilityHint(entry.dir ? Text("Open folder") : selecting ? Text("Select") : Text("Download"))
            if !selecting {
                Menu {
                    if entry.dir {
                        Button { activate(entry, folder: folder) } label: {
                            Label("Open folder", systemImage: "folder")
                        }
                    } else {
                        Button { choice = .download(entry) } label: { Label("Download", systemImage: "arrow.down") }
                        Button { selecting = true; markedName = entry.name } label: {
                            Label("Select", systemImage: "checkmark.square")
                        }
                    }
                    Button { showFolder = true } label: { Label("Folder details", systemImage: "info.circle") }
                } label: {
                    Image(systemName: "ellipsis").toolGlyph().foregroundStyle(Color.peerMuted).toolTarget()
                }
                .accessibilityLabel("More actions")
                .accessibilityValue(Text(verbatim: entry.name))
            }
        }.disabled(!valid)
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
    let complete: (URL?) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(complete) }

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIDocumentPickerViewController, context: Context) {}

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        let complete: (URL?) -> Void
        init(_ complete: @escaping (URL?) -> Void) { self.complete = complete }
        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { complete(nil) }
        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            complete(urls.first)
        }
    }
}
