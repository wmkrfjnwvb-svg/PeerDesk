import SwiftUI

private struct Selection: Identifiable {
    let id = UUID()
    let owner: String?
    let entry: BookEntry?
}

struct DevicesScreen: View {
    @ObservedObject var session: Session
    let select: (String, DeviceAction) -> Void
    @EnvironmentObject private var account: Account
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
                filters
                group(local, owner: nil)
                if let user = account.profile {
                    group(account.book, owner: user.session)
                } else {
                    NavigationLink { AccountScreen() } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "person.crop.circle").font(.title2)
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Account devices").font(.headline).foregroundStyle(.primary)
                                Text("Sign in to sync your devices.").font(.footnote).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Image(systemName: "chevron.right").font(.footnote)
                        }.frame(minHeight: 44)
                    }.card()
                }
                if let message = account.message {
                    Label(message, systemImage: "info.circle").font(.footnote).foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: 960)
            .padding(.horizontal, 18).padding(.vertical, 12)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Color(uiColor: .systemGroupedBackground))
        .navigationTitle("Devices")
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

    private var filters: some View {
        HStack(spacing: 10) {
            HStack {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Name or device code", text: $search)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                if !search.isEmpty {
                    Button { search = "" } label: { Image(systemName: "xmark.circle.fill") }
                        .foregroundStyle(.secondary).accessibilityLabel("Clear search")
                }
            }
            .padding(.horizontal, 13).frame(minHeight: 46)
            .background(Color(uiColor: .secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.secondary.opacity(0.2)))
            Button { favorites.toggle() } label: {
                Image(systemName: favorites ? "star.fill" : "star").font(.title3)
                    .foregroundStyle(favorites ? Color.orange : Color.secondary)
                    .frame(width: 46, height: 46)
                    .background(Color(uiColor: .secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 12))
                    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.secondary.opacity(0.2)))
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
                if owner == nil { Text("On this device").font(.headline) }
                else { Text("Account devices").font(.headline) }
                Text(verbatim: "\(entries.count)").font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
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
                        .font(.title2).foregroundStyle(.secondary).accessibilityHidden(true)
                    if book.devices.isEmpty {
                        Text("No devices yet").font(.subheadline).foregroundStyle(.secondary)
                        Button { editor = Selection(owner: owner, entry: nil) } label: {
                            Label("Add device", systemImage: "plus")
                        }.buttonStyle(.bordered)
                    } else {
                        Text("No matching devices").font(.subheadline).foregroundStyle(.secondary)
                        Button("Reset filters") { search = ""; favorites = false }
                    }
                }.frame(maxWidth: .infinity).padding(.vertical, 8).card()
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 290), spacing: 14)], spacing: 12) {
                    ForEach(entries) { entry in
                        deviceCard(entry, owner: owner)
                    }
                }.disabled(suspended)
            }
        }
    }

    private func deviceCard(_ entry: BookEntry, owner: String?) -> some View {
        let recent = session.history.devices.first { $0.code == entry.code && $0.server == session.form.endpoint }
        let code = [entry.code.prefix(3), entry.code.dropFirst(3).prefix(3), entry.code.suffix(3)].joined(separator: " ")
        let icon = recent?.os == "macOS" ? "apple.logo" : recent?.os == "Android" ? "smartphone" : "desktopcomputer"
        return VStack(spacing: 12) {
            HStack(spacing: 10) {
                Button { select(entry.code, .desktop) } label: {
                    HStack(spacing: 12) {
                        Image(systemName: icon).font(.title3.weight(.medium)).foregroundStyle(.tint)
                            .frame(width: 44, height: 44)
                            .background(.blue.opacity(0.1), in: RoundedRectangle(cornerRadius: 12))
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(spacing: 6) {
                                Text(verbatim: entry.name).font(.headline).lineLimit(1).truncationMode(.middle)
                                if entry.favorite { Image(systemName: "star.fill").font(.caption).foregroundStyle(.orange) }
                            }
                            Text(verbatim: code).font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
                                .lineLimit(1).minimumScaleFactor(0.8)
                        }
                        Spacer(minLength: 0)
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityHint("Remote control")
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
                    Image(systemName: "ellipsis").foregroundStyle(.secondary).frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }.accessibilityLabel("More actions")
            }
            Divider()
            HStack(spacing: 10) {
                Button { select(entry.code, .desktop) } label: {
                    Text("Remote control").font(.subheadline.weight(.semibold)).frame(minHeight: 44)
                }
                Spacer(minLength: 0)
                ForEach([DeviceAction.terminal, .files]) { action in
                    Button { select(entry.code, action) } label: {
                        Image(systemName: action.icon).font(.body.weight(.medium))
                            .frame(width: 44, height: 44)
                            .background(.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 11))
                    }.accessibilityLabel(Text(action.title))
                }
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
                TextField("Name", text: $name)
                TextField("Device code", text: $code).keyboardType(.numberPad).disabled(target.entry != nil)
                Toggle("Favorite", isOn: $favorite)
                if duplicate { Text("Device already saved.") }
                else { Text("Enter a name (1–40 characters) and a 9-digit code.") }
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
