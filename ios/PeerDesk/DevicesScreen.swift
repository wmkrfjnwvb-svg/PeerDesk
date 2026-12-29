import SwiftUI

private struct Selection: Identifiable {
    let id = UUID()
    let owner: String?
    let entry: BookEntry?
    var suggestion: RecentDevice? = nil
}

struct DevicesScreen: View {
    @ObservedObject var session: Session
    let newConnection: () -> Void
    let select: (String, DeviceAction) -> Void
    @EnvironmentObject private var account: Account
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var searching: Bool
    @AppStorage private var data: Data
    @AppStorage private var layoutData: Data

    init(session: Session, newConnection: @escaping () -> Void, select: @escaping (String, DeviceAction) -> Void) {
        self.session = session
        self.newConnection = newConnection
        self.select = select
        let suffix = session.account?.profile.map { "." + $0.id } ?? ""
        _data = AppStorage(wrappedValue: Data(), "localBook" + suffix)
        _layoutData = AppStorage(wrappedValue: Data(), "localBook.layout" + suffix)
    }
    @State private var selections: [String: String] = [:]
    @State private var filtersByBook: [String: DeviceOrganization.Filter] = [:]
    @State private var organizer: Selection?
    @State private var search = ""
    @State private var favorites = false
    @State private var editor: Selection?
    @State private var deletion: Selection?
    @State private var showingLimit = false

    private var local: DeviceBook {
        (try? JSONDecoder().decode(DeviceBook.self, from: data)) ?? DeviceBook()
    }

    private func organization(_ owner: String?) -> DeviceOrganization {
        if owner != nil { return account.organization }
        return (try? JSONDecoder().decode(DeviceOrganization.self, from: layoutData)) ?? DeviceOrganization()
    }

    private func organize(_ layout: DeviceOrganization, owner: String?) {
        if let owner { account.organize(layout, owner: owner) }
        else if let encoded = try? JSONEncoder().encode(layout) { layoutData = encoded }
    }

    var body: some View {
        GeometryReader { proxy in
            let page = DevicePageLayout(width: proxy.size.width, largeType: typeSize >= .xxLarge, hasOptions: false)
            let axis = page.inlineFilters ? AnyLayout(HStackLayout(spacing: 12))
                                          : AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    if !local.devices.isEmpty || account.profile != nil || !search.isEmpty || favorites {
                        axis {
                            if page.inlineFilters { newButton; Spacer(minLength: 0) }
                            filters.frame(maxWidth: page.inlineFilters ? 330 : .infinity)
                        }
                    }
                    group(local, owner: nil)
                    if let user = account.profile {
                        if !account.peers.isEmpty && !favorites && search.isEmpty {
                            Text("Other signed-in devices").font(.headline)
                            ForEach(Array(account.peers.enumerated()), id: \.offset) { _, peer in
                                let available = peer.code.count == 9 && peer.code.allSatisfy { $0.isASCII && $0.isNumber }
                                Button {
                                    if available { select(peer.code, .desktop) }
                                } label: {
                                    HStack {
                                        Image(systemName: "laptopcomputer.and.iphone")
                                        VStack(alignment: .leading) {
                                            Text(verbatim: peer.name).font(.headline)
                                            Text(verbatim: peer.platform + "  " + peer.code).font(.footnote)
                                        }
                                        Spacer()
                                        Text(Date(timeIntervalSince1970: Double(peer.last_seen)), style: .relative).font(.caption)
                                    }.frame(minHeight: 48)
                                }.disabled(!available)
                            }
                        }
                        group(account.book, owner: user.session)
                    } else if account.profile == nil {
                        NavigationLink { AccountScreen() } label: {
                            HStack(spacing: 12) {
                                Image(systemName: "person.crop.circle").font(.title2)
                                VStack(alignment: .leading, spacing: 4) {
                                    Text("Account devices").font(.headline).foregroundStyle(.primary)
                                    Text("Sign in to sync your devices.").font(.footnote).foregroundStyle(Color.peerMuted)
                                }
                                Spacer()
                                Image(systemName: "chevron.right").font(.footnote)
                            }.frame(minHeight: 44)
                        }.card()
                    }
                    if !page.inlineFilters || (local.devices.isEmpty && account.profile == nil) {
                        newButton.frame(maxWidth: .infinity)
                    }
                    if let message = account.message {
                        Label(message, systemImage: "info.circle").font(.footnote).foregroundStyle(Color.peerMuted)
                    }
                }
                .frame(maxWidth: page.columnWidth)
                .padding(.horizontal, page.margin).padding(.vertical, 12)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .modifier(MainPageBackground())
        .background(Color.peerBackground)
        .navigationTitle("My devices")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    if local.full { showingLimit = true }
                    else { editor = Selection(owner: nil, entry: nil) }
                } label: { Label("Add device", systemImage: "plus") }
            }
        }
        .sheet(item: $organizer) { request in
            let key = request.owner ?? "local"
            let layout = organization(request.owner)
            let selection = request.entry.map { layout.members[$0.code] ?? "" } ?? selections[key]
            GroupChooser(layout: layout, selected: selection, moving: request.entry) { result, selected in
                organize(result, owner: request.owner)
                if request.entry == nil { selections[key] = selected }
            }
        }
        .sheet(item: $editor) { target in
            let book = target.owner == nil ? local : account.book
            EntryEditor(target: target, book: book) { entry in
                change(entry, owner: target.owner, adding: target.entry == nil)
                filtersByBook[target.owner ?? "local"] = nil
                search = ""
                if !entry.favorite { favorites = false }
            }
        }
        .alert("You can save up to 5,000 devices. Remove a device to add another.", isPresented: $showingLimit) {
            Button("OK", role: .cancel) {}
        }
        .alert("Remove device?", isPresented: Binding(get: { deletion != nil }, set: { if !$0 { deletion = nil } }),
               presenting: deletion) { target in
            Button("Remove", role: .destructive) {
                if let entry = target.entry { change(entry, owner: target.owner, remove: true) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { target in
            Text(verbatim: target.entry?.name ?? target.suggestion?.name ?? "")
            if target.owner != nil { Text("This removes it from the account on all devices.") }
        }
    }

    private var newButton: some View {
        Button(action: newConnection) { Label("New connection", systemImage: "desktopcomputer") }
            .buttonStyle(PeerActionStyle(subtle: true))
    }

    private var filters: some View {
        HStack(spacing: 10) {
            HStack {
                Image(systemName: "magnifyingglass").foregroundStyle(Color.peerMuted)
                TextField("Name or device code", text: $search)
                    .focused($searching).submitLabel(.search).onSubmit { searching = false }
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityIdentifier("device.search")
                if !search.isEmpty {
                    Button { search = "" } label: {
                        Image(systemName: "xmark.circle.fill").toolGlyph().toolTarget()
                    }
                    .foregroundStyle(Color.peerMuted).accessibilityLabel("Clear search")
                }
            }
            .padding(.leading, 12).padding(.trailing, search.isEmpty ? 12 : 2).frame(minHeight: 46)
            .inputSurface(focused: searching, inset: true)
            Button { favorites.toggle() } label: {
                Image(systemName: favorites ? "star.fill" : "star").font(.title3)
                    .foregroundStyle(favorites ? Color.peerAction : Color.peerMuted)
                    .frame(width: 46, height: 46)
                    .background(favorites ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("Favorites only")
            .accessibilityAddTraits(favorites ? .isSelected : [])
        }
    }

    private func group(_ book: DeviceBook, owner: String?) -> some View {
        let key = owner ?? "local"
        let layout = organization(owner)
        let selected = selections[key].flatMap { $0.isEmpty || layout.group($0) != nil ? $0 : nil }
        let filter = filtersByBook[key] ?? .all
        let recent = session.history.devices.filter { $0.server == session.form.endpoint }
        let entries = layout.visible(book.matching(search).filter { !favorites || $0.favorite },
                                     selected: selected, filter: filter, recent: recent)
        let suspended = owner != nil && (account.busy || !account.loaded)
        let suggestions = owner == nil && !favorites && search.isEmpty && selected == nil && filter == .all
            ? book.suggestions(in: session.history.devices, endpoint: session.form.endpoint) : []
        return VStack(alignment: .leading, spacing: 8) {
            if owner != nil || !book.devices.isEmpty || account.profile != nil {
                HStack(spacing: 8) {
                    if owner == nil {
                        if account.profile == nil { Text("All devices").font(.headline) }
                        else { Text("On this device").font(.headline) }
                    }
                    else { Text("Account devices").font(.headline) }
                    Text(verbatim: "\(entries.count)").font(.subheadline.monospacedDigit()).foregroundStyle(Color.peerMuted)
                    Spacer(minLength: 0)
                    if owner != nil {
                        if account.busy { ProgressView().frame(width: 44, height: 44) }
                        else {
                            Button { account.reload() } label: {
                                Image(systemName: "arrow.clockwise").toolGlyph().toolTarget()
                            }.accessibilityLabel("Reload account devices")
                        }
                        Button {
                            if book.full { showingLimit = true }
                            else { editor = Selection(owner: owner, entry: nil) }
                        } label: {
                            Image(systemName: "plus").toolGlyph().toolTarget()
                        }.disabled(suspended).accessibilityLabel("Add account device")
                    }
                }.frame(minHeight: 36)
            }
            if !book.devices.isEmpty || !layout.groups.isEmpty {
                BookControls(layout: layout, selected: selected, filter: filter,
                             open: { organizer = Selection(owner: owner, entry: nil) },
                             apply: { result, chosen in
                                 organize(result, owner: owner)
                                 filtersByBook[key] = chosen
                             }).disabled(suspended)
            }
            if entries.isEmpty && !suspended && suggestions.isEmpty {
                VStack(spacing: 12) {
                    if book.devices.isEmpty {
                        if !typeSize.isAccessibilitySize { EmptyDevicesArtwork() }
                        Text("No devices yet").font(.subheadline).foregroundStyle(Color.peerMuted)
                        Text("Add the code shown on the computer you want to control.")
                            .font(.footnote).foregroundStyle(Color.peerMuted).multilineTextAlignment(.center)
                        Button { editor = Selection(owner: owner, entry: nil) } label: {
                            Label("Add device", systemImage: "plus")
                        }.buttonStyle(PeerActionStyle())
                    } else {
                        Image(systemName: "magnifyingglass").font(.title2)
                            .foregroundStyle(Color.peerMuted).accessibilityHidden(true)
                        Text("No matching devices").font(.subheadline).foregroundStyle(Color.peerMuted)
                        Button("Reset filters") {
                            search = ""
                            favorites = false
                            selections[key] = nil
                            filtersByBook[key] = nil
                        }
                            .buttonStyle(PeerActionStyle(subtle: true))
                    }
                }.frame(maxWidth: .infinity).padding(.vertical, 24)
            } else {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(entries) { entry in
                        deviceCard(entry, owner: owner, group: layout.group(layout.members[entry.code])?.name)
                    }
                }.disabled(suspended)
            }
            if !suggestions.isEmpty { suggestionsList(suggestions) }
        }
    }

    private func suggestionsList(_ suggestions: [RecentDevice]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Add from recent devices").font(.headline).padding(.top, 8)
            ForEach(suggestions) { peer in
                HStack(spacing: 8) {
                    Button { select(peer.code, .desktop) } label: {
                        HStack(spacing: 12) {
                            if !typeSize.isAccessibilitySize { DeviceArtwork(peer: peer) }
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: peer.name.isEmpty ? peer.formattedCode : peer.name)
                                    .font(.subheadline.weight(.semibold)).foregroundStyle(Color.peerInk)
                                    .lineLimit(2).truncationMode(.middle)
                                let parts = [peer.name.isEmpty ? "" : peer.formattedCode, peer.os].filter { !$0.isEmpty }
                                if !parts.isEmpty {
                                    Text(verbatim: parts.joined(separator: "  ·  ")).font(.footnote.monospacedDigit())
                                        .foregroundStyle(Color.peerMuted)
                                }
                            }
                            Spacer(minLength: 0)
                        }
                        .frame(minHeight: 60).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).accessibilityHint("Remote control")
                    .accessibilityIdentifier("device.recent.connect." + peer.code)
                    Button { editor = Selection(owner: nil, entry: nil, suggestion: peer) } label: {
                        Image(systemName: "plus").toolGlyph().toolTarget()
                    }
                    .accessibilityLabel("Add device")
                    .accessibilityIdentifier("device.recent." + peer.code)
                }
                Divider()
            }
        }
    }

    private func deviceCard(_ entry: BookEntry, owner: String?, group: String?) -> some View {
        let recent = session.history.devices.first { $0.code == entry.code && $0.server == session.form.endpoint }
        let code: String = [entry.code.prefix(3), entry.code.dropFirst(3).prefix(3), entry.code.suffix(3)].joined(separator: " ")
        let os = recent?.os ?? ""
        let detail = [code, os, group ?? ""].filter { !$0.isEmpty }.joined(separator: "  ·  ")
        return HStack(spacing: 6) {
            Button { select(entry.code, .desktop) } label: {
                HStack(spacing: 12) {
                    if !typeSize.isAccessibilitySize {
                        DeviceArtwork(peer: recent)
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: entry.name).font(.headline).lineLimit(2).truncationMode(.middle)
                        Text(verbatim: detail).font(.footnote.monospacedDigit()).foregroundStyle(Color.peerMuted)
                            .lineLimit(typeSize.isAccessibilitySize ? 3 : 2).minimumScaleFactor(0.9)
                    }
                    Spacer(minLength: 0)
                }
                .frame(maxWidth: .infinity, minHeight: 64, alignment: .leading)
                .padding(.vertical, 5).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Remote control")
            .accessibilityIdentifier("device.connect." + entry.code)
            Button {
                var copy = entry
                copy.favorite.toggle()
                change(copy, owner: owner)
            } label: {
                Image(systemName: entry.favorite ? "star.fill" : "star")
                    .font(.body).foregroundStyle(entry.favorite ? Color.peerAction : Color.peerMuted)
                    .toolTarget()
            }
            .accessibilityLabel(entry.favorite ? Text("Unfavorite") : Text("Favorite"))
            .accessibilityValue(Text(verbatim: entry.name + " · " + code))
            .accessibilityIdentifier("device.favorite." + entry.code)
            Menu {
                ForEach(DeviceAction.allCases) { action in
                    Button { select(entry.code, action) } label: { Label(action.title, systemImage: action.icon) }
                }
                Divider()
                Button { organizer = Selection(owner: owner, entry: entry) } label: {
                    Label("Move to group", systemImage: "folder")
                }
                Button { editor = Selection(owner: owner, entry: entry) } label: { Label("Rename", systemImage: "pencil") }
                Button(role: .destructive) { deletion = Selection(owner: owner, entry: entry) } label: {
                    Label("Remove", systemImage: "trash")
                }
            } label: {
                Image(systemName: "ellipsis").toolGlyph().foregroundStyle(Color.peerMuted).toolTarget()
            }.accessibilityLabel("More actions")
                .accessibilityValue(Text(verbatim: entry.name + " · " + code))
                .accessibilityIdentifier("device.more")
        }
        .overlay(alignment: .top) { Divider() }
    }

    private func change(_ entry: BookEntry, owner: String?, remove: Bool = false, adding: Bool = false) {
        if !remove && !(owner == nil ? local : account.book).canSave(entry) {
            showingLimit = true
            return
        }
        let newGroup = adding ? selections[owner ?? "local"] : nil
        if let owner {
            account.change(entry, remove: remove, owner: owner, newGroup: newGroup)
        } else {
            var book = local
            if remove { book.remove(entry) } else { book.save(entry) }
            if let encoded = try? JSONEncoder().encode(book) { data = encoded }
            var layout = organization(nil)
            if let newGroup { layout.move(entry.code, to: newGroup) }
            layout.retain(book)
            organize(layout, owner: nil)
        }
    }
}

private struct EntryEditor: View {
    @Environment(\.dismiss) private var dismiss
    let target: Selection
    let book: DeviceBook
    let save: (BookEntry) -> Void
    @State private var name: String
    @State private var code: String
    @State private var favorite: Bool
    @FocusState private var field: Field?
    private enum Field { case name, code }

    init(target: Selection, book: DeviceBook, save: @escaping (BookEntry) -> Void) {
        self.target = target
        self.book = book
        self.save = save
        _name = State(initialValue: target.entry?.name ?? target.suggestion?.name ?? "")
        _code = State(initialValue: target.entry?.code ?? target.suggestion?.code ?? "")
        _favorite = State(initialValue: target.entry?.favorite ?? false)
    }

    var body: some View {
        NavigationStack {
            let entry = BookEntry(code: code, name: name, favorite: favorite)
            let duplicate = target.entry == nil && book.devices.contains { $0.code == code }
            Form {
                Section {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Name").font(.subheadline.weight(.medium))
                        TextField("Name", text: $name)
                            .focused($field, equals: .name)
                            .submitLabel(target.entry == nil ? .next : .done)
                            .onSubmit { field = target.entry == nil ? .code : nil }
                            .accessibilityIdentifier("device.name")
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Device code").font(.subheadline.weight(.medium))
                        TextField("Device code", text: $code, prompt: Text("9 digits"))
                            .keyboardType(.numberPad).disabled(target.entry != nil)
                            .monospacedDigit().focused($field, equals: .code)
                            .accessibilityIdentifier("device.code")
                            .onChange(of: code) { _, value in
                                code = value.filter { !$0.isWhitespace }
                            }
                    }
                    Toggle("Favorite", isOn: $favorite)
                } footer: {
                    if duplicate {
                        Label("Device already saved.", systemImage: "exclamationmark.circle")
                            .foregroundStyle(Color.peerWarning)
                    } else { Text("Enter a name (1–40 characters) and a 9-digit code.") }
                }
            }
            .navigationTitle(target.owner == nil ? Text("On this device") : Text("Account devices"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItemGroup(placement: .keyboard) {
                    Spacer()
                    Button("Done") { field = nil }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        if let entry { save(entry); dismiss() }
                    }.disabled(entry == nil || duplicate)
                }
            }
            .onAppear { if target.entry == nil { field = .name } }
        }
        .modifier(PrivacyCover())
    }
}
