import SwiftUI

private struct Selection: Identifiable {
    let id = UUID()
    let owner: String?
    let entry: BookEntry?
}

struct DevicesScreen: View {
    @ObservedObject var session: Session
    let newConnection: () -> Void
    let select: (String, DeviceAction) -> Void
    @Environment(\.horizontalSizeClass) private var widthClass
    @Environment(\.verticalSizeClass) private var heightClass
    @EnvironmentObject private var account: Account
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var searching: Bool
    @AppStorage("localBook") private var data = Data()
    @State private var search = ""
    @State private var favorites = false
    @State private var editor: Selection?
    @State private var deletion: Selection?

    private var local: DeviceBook {
        (try? JSONDecoder().decode(DeviceBook.self, from: data)) ?? DeviceBook()
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize {
                    HStack(spacing: 16) {
                        newButton.fixedSize()
                        Spacer(minLength: 0)
                        filters.frame(maxWidth: 330)
                    }
                } else {
                    VStack(alignment: .leading, spacing: 12) {
                        newButton
                        filters
                    }
                }
                group(local, owner: nil)
                if let user = account.profile {
                    group(account.book, owner: user.session)
                } else {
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
                if let message = account.message {
                    Label(message, systemImage: "info.circle").font(.footnote).foregroundStyle(Color.peerMuted)
                }
            }
            .frame(maxWidth: 960)
            .padding(.horizontal, widthClass == .regular ? 36 : 20).padding(.vertical, 12)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .modifier(MainPageBackground())
        .background(Color.peerBackground)
        .navigationTitle("My devices")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    editor = Selection(owner: nil, entry: nil)
                } label: { Label("Add device", systemImage: "plus") }
            }
        }
        .sheet(item: $editor) { target in
            let book = target.owner == nil ? local : account.book
            EntryEditor(target: target, book: book) { entry in
                change(entry, owner: target.owner)
                search = ""
                if !entry.favorite { favorites = false }
            }
        }
        .alert("Remove device?", isPresented: Binding(get: { deletion != nil }, set: { if !$0 { deletion = nil } }),
               presenting: deletion) { target in
            Button("Remove", role: .destructive) {
                if let entry = target.entry { change(entry, owner: target.owner, remove: true) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { target in
            Text(verbatim: target.entry?.name ?? "")
            if target.owner != nil { Text("This removes it from the account on all devices.") }
        }
    }

    private var newButton: some View {
        Button(action: newConnection) { Label("New connection", systemImage: "plus") }
            .buttonStyle(PeerActionStyle())
    }

    private var filters: some View {
        HStack(spacing: 10) {
            HStack {
                Image(systemName: "magnifyingglass").foregroundStyle(Color.peerMuted)
                TextField("Name or device code", text: $search)
                    .focused($searching).submitLabel(.search)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityIdentifier("device.search")
                if !search.isEmpty {
                    Button { search = "" } label: {
                        Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                    }
                        .foregroundStyle(Color.peerMuted).accessibilityLabel("Clear search")
                }
            }
            .padding(.leading, 12).padding(.trailing, search.isEmpty ? 12 : 2).frame(minHeight: 46)
            .background(Color.peerField, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(
                searching ? Color.peerBlue : Color.clear, lineWidth: 2))
            Button { favorites.toggle() } label: {
                Image(systemName: favorites ? "star.fill" : "star").font(.title3)
                    .foregroundStyle(favorites ? Color.peerAction : Color.peerMuted)
                    .frame(width: 46, height: 46)
                    .background(favorites ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 9))
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("Favorites only")
            .accessibilityAddTraits(favorites ? .isSelected : [])
        }
    }

    private func group(_ book: DeviceBook, owner: String?) -> some View {
        let entries = book.matching(search).filter { !favorites || $0.favorite }
        let suspended = owner != nil && (account.busy || !account.loaded)
        return VStack(alignment: .leading, spacing: 8) {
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
                            Image(systemName: "arrow.clockwise").frame(width: 44, height: 44)
                        }.accessibilityLabel("Reload account devices")
                    }
                    if book.devices.count < 200 {
                        Button { editor = Selection(owner: owner, entry: nil) } label: {
                            Image(systemName: "plus").frame(width: 44, height: 44)
                        }.disabled(suspended).accessibilityLabel("Add account device")
                    }
                }
            }.frame(minHeight: 36)
            if entries.isEmpty && !suspended {
                VStack(spacing: 12) {
                    Image(systemName: book.devices.isEmpty ? "desktopcomputer" : "magnifyingglass")
                        .font(.title2).foregroundStyle(Color.peerMuted).accessibilityHidden(true)
                    if book.devices.isEmpty {
                        Text("No devices yet").font(.subheadline).foregroundStyle(Color.peerMuted)
                        Text("Add the code shown on the computer you want to control.")
                            .font(.footnote).foregroundStyle(Color.peerMuted).multilineTextAlignment(.center)
                        Button { editor = Selection(owner: owner, entry: nil) } label: {
                            Label("Add device", systemImage: "plus")
                        }.buttonStyle(PeerActionStyle(subtle: true))
                    } else {
                        Text("No matching devices").font(.subheadline).foregroundStyle(Color.peerMuted)
                        Button("Reset filters") { search = ""; favorites = false }
                            .buttonStyle(PeerActionStyle(subtle: true))
                    }
                }.frame(maxWidth: .infinity).padding(.vertical, 8).card()
            } else {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(entries) { entry in
                        deviceCard(entry, owner: owner)
                    }
                }.disabled(suspended)
            }
        }
    }

    private func deviceCard(_ entry: BookEntry, owner: String?) -> some View {
        let recent = session.history.devices.first { $0.code == entry.code && $0.server == session.form.endpoint }
        let code: String = [entry.code.prefix(3), entry.code.dropFirst(3).prefix(3), entry.code.suffix(3)].joined(separator: " ")
        let icon: String
        switch recent?.os {
        case "macOS": icon = "laptopcomputer"
        case "Android": icon = "smartphone"
        case "Linux": icon = "server.rack"
        default: icon = "desktopcomputer"
        }
        let os = recent?.os ?? ""
        let detail = os.isEmpty ? code : os + "   " + code
        let wide = (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize
        return VStack(spacing: 6) {
            HStack(spacing: 6) {
                Button { select(entry.code, .desktop) } label: {
                    HStack(spacing: 12) {
                        if !typeSize.isAccessibilitySize {
                            Image(systemName: icon).font(.title2)
                                .frame(width: 32, height: 44)
                                .accessibilityHidden(true)
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                Text(verbatim: entry.name).font(.headline).lineLimit(2).truncationMode(.middle)
                                if entry.favorite {
                                    Image(systemName: "star.fill").font(.caption).foregroundStyle(Color.peerWarning)
                                        .accessibilityLabel("Favorite")
                                }
                            }
                            Text(verbatim: detail).font(.footnote.monospacedDigit()).foregroundStyle(Color.peerMuted)
                                .lineLimit(typeSize.isAccessibilitySize ? 3 : 2).minimumScaleFactor(0.9)
                        }
                        Spacer(minLength: 0)
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityHint("Remote control")
                if wide {
                    ForEach([DeviceAction.files, .terminal]) { action in
                        Button { select(entry.code, action) } label: {
                            Label(action.title, systemImage: action.icon)
                                .font(.subheadline).fixedSize().frame(minHeight: 44)
                        }
                        .foregroundStyle(Color.peerMuted)
                        .accessibilityIdentifier("device.inline." + action.rawValue)
                    }
                }
                if !typeSize.isAccessibilitySize {
                    Button { select(entry.code, .desktop) } label: {
                        HStack(spacing: 4) {
                            Text("Connect")
                            Image(systemName: "arrow.up.right")
                        }
                        .font(.subheadline.weight(.semibold)).frame(minHeight: 44)
                        .padding(.horizontal, wide ? 14 : 0)
                        .overlay(RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(Color.peerMuted.opacity(wide ? 0.28 : 0)))
                    }.accessibilityIdentifier("device.inline.desktop")
                }
                Menu {
                    ForEach(DeviceAction.allCases) { action in
                        Button { select(entry.code, action) } label: { Label(action.title, systemImage: action.icon) }
                    }
                    Divider()
                    Button { editor = Selection(owner: owner, entry: entry) } label: { Label("Edit", systemImage: "pencil") }
                    Button {
                        var copy = entry
                        copy.favorite.toggle()
                        change(copy, owner: owner)
                    } label: {
                        if entry.favorite { Label("Unfavorite", systemImage: "star.slash") }
                        else { Label("Favorite", systemImage: "star") }
                    }
                    Button(role: .destructive) { deletion = Selection(owner: owner, entry: entry) } label: {
                        Label("Remove", systemImage: "trash")
                    }
                } label: {
                    Image(systemName: "ellipsis").foregroundStyle(Color.peerMuted).frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }.accessibilityLabel("More actions")
                    .accessibilityIdentifier("device.more")
            }
            if typeSize.isAccessibilitySize {
                ConnectionActions(primary: .desktop, home: false) { select(entry.code, $0) }
            }
        }.card()
    }

    private func change(_ entry: BookEntry, owner: String?, remove: Bool = false) {
        if let owner {
            account.change(entry, remove: remove, owner: owner)
        } else {
            var book = local
            if remove { book.remove(entry) } else { book.save(entry) }
            if let encoded = try? JSONEncoder().encode(book) { data = encoded }
        }
    }
}

private struct EntryEditor: View {
    @Environment(\.dismiss) private var dismiss
    let target: Selection
    let book: DeviceBook
    let save: (BookEntry) -> Void
    @State private var name = ""
    @State private var code = ""
    @State private var favorite = false

    var body: some View {
        NavigationStack {
            let entry = BookEntry(code: code, name: name, favorite: favorite)
            let duplicate = target.entry == nil && book.devices.contains { $0.code == code }
            Form {
                Section {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Name").font(.subheadline.weight(.medium))
                        TextField("Name", text: $name)
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Device code").font(.subheadline.weight(.medium))
                        TextField("Device code", text: $code, prompt: Text("9 digits"))
                            .keyboardType(.numberPad).disabled(target.entry != nil)
                            .monospacedDigit()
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
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        if let entry { save(entry); dismiss() }
                    }.disabled(entry == nil || duplicate)
                }
            }
            .onAppear {
                name = target.entry?.name ?? ""
                code = target.entry?.code ?? ""
                favorite = target.entry?.favorite ?? false
            }
        }
    }
}
