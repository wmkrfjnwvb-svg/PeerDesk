import SwiftUI

private struct Selection: Identifiable {
    let id = UUID()
    let owner: String?
    let entry: BookEntry?
}

struct DevicesScreen: View {
    @EnvironmentObject private var account: Account
    @AppStorage("localBook") private var data = Data()
    @State private var search = ""
    @State private var editor: Selection?
    @State private var deletion: Selection?
    let select: (String) -> Void

    private var local: DeviceBook {
        (try? JSONDecoder().decode(DeviceBook.self, from: data)) ?? DeviceBook()
    }

    var body: some View {
        List {
            section(local, owner: nil)
            if let user = account.profile {
                section(account.book, owner: user.session)
                if let message = account.message { Text(message) }
                Button("Reload account devices") { account.reload() }.disabled(account.busy)
            } else {
                NavigationLink { AccountScreen() } label: {
                    Label("Account", systemImage: "person.crop.circle")
                }
                if let message = account.message { Text(message) }
            }
            if account.busy { ProgressView() }
        }
        .navigationTitle("Devices")
        .searchable(text: $search, prompt: "Name or device code")
        .sheet(item: $editor) { target in
            let book = target.owner == nil ? local : account.book
            EntryEditor(target: target, book: book) { entry in
                change(entry, owner: target.owner)
                search = ""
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

    private func section(_ book: DeviceBook, owner: String?) -> some View {
        Section {
            ForEach(book.matching(search)) { entry in
                HStack {
                    Button { select(entry.code) } label: {
                        HStack(spacing: 12) {
                            Image(systemName: entry.favorite ? "star.fill" : "desktopcomputer")
                                .foregroundStyle(entry.favorite ? Color.orange : Color.accentColor)
                            VStack(alignment: .leading) {
                                Text(verbatim: entry.name).font(.headline)
                                Text(verbatim: entry.code).font(.subheadline.monospaced()).foregroundStyle(.secondary)
                            }
                            Spacer()
                        }.contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityHint("Fill device code")
                    Menu {
                        Button("Edit") { editor = Selection(owner: owner, entry: entry) }
                        Button {
                            var copy = entry
                            copy.favorite.toggle()
                            change(copy, owner: owner)
                        } label: {
                            if entry.favorite { Text("Unfavorite") } else { Text("Favorite") }
                        }
                        Button("Remove", role: .destructive) { deletion = Selection(owner: owner, entry: entry) }
                    } label: {
                        Image(systemName: "ellipsis").frame(width: 44, height: 44)
                    }.accessibilityLabel("More actions")
                }
            }
            if owner == nil || book.devices.count < 200 {
                Button { editor = Selection(owner: owner, entry: nil) } label: {
                    Label("Add device", systemImage: "plus.circle")
                }
            }
        } header: {
            if owner == nil { Text("On this device") } else { Text("Account devices") }
        } footer: {
            if owner == nil { Text("Local entries stay here. Select a device to fill its code on the current server.") }
            else { Text("Account changes apply across devices. Only names, codes and favorites are shared.") }
        }
        .disabled(owner != nil && (account.busy || !account.loaded))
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
