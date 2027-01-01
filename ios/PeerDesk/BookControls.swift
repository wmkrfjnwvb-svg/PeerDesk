import SwiftUI

struct BookControls: View {
    let layout: DeviceOrganization
    let selected: String?
    let filter: DeviceOrganization.Filter
    let open: () -> Void
    let apply: (DeviceOrganization, DeviceOrganization.Filter) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    private var order: Binding<DeviceOrganization.Order> {
        Binding(get: { layout.order }, set: { next in
            var copy = layout
            copy.order = next
            copy.descending = false
            apply(copy, filter)
        })
    }

    private var direction: Binding<Bool> {
        Binding(get: { layout.descending }, set: { value in
            var copy = layout
            copy.descending = value
            apply(copy, filter)
        })
    }

    var body: some View {
        HStack(spacing: 8) {
            Button(action: open) {
                HStack(spacing: 6) {
                    Image(systemName: "folder")
                    if let selected {
                        if selected.isEmpty { Text("Ungrouped") }
                        else { Text(verbatim: layout.fullName(selected)).lineLimit(1).truncationMode(.head) }
                    } else { Text("Groups") }
                    Image(systemName: "chevron.down").font(.caption)
                }.frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
            }
            .accessibilityIdentifier("book.groups")
            Spacer(minLength: 0)
            Menu {
                Picker("Filter", selection: Binding(get: { filter }, set: { apply(layout, $0) })) {
                    ForEach(DeviceOrganization.Filter.allCases, id: \.self) { option in
                        Text(LocalizedStringKey(option.rawValue)).tag(option)
                    }
                }
                Picker("Sort by", selection: order) {
                    ForEach(DeviceOrganization.Order.allCases, id: \.self) { option in
                        Text(LocalizedStringKey(option.rawValue)).tag(option)
                    }
                }
                if layout.order != .favorites {
                    Picker("Order", selection: direction) {
                        if layout.order == .recent {
                            Text("Most recent first").tag(false)
                            Text("Least recent first").tag(true)
                        } else {
                            Text("Ascending").tag(false)
                            Text("Descending").tag(true)
                        }
                    }
                }
                Button("Reset filters") {
                    var copy = layout
                    copy.order = .favorites
                    copy.descending = false
                    apply(copy, .all)
                }
            } label: {
                HStack(spacing: 6) {
                    if !typeSize.isAccessibilitySize && filter != .all {
                        Text(LocalizedStringKey(filter.rawValue)).lineLimit(1)
                    }
                    Image(systemName: filter != .all || layout.order != .favorites
                          ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
                        .font(.title3).toolTarget()
                }
            }
            .accessibilityLabel("Filter and sort")
            .accessibilityIdentifier("book.sort")
        }
        .font(.subheadline.weight(.medium))
    }
}

struct GroupChooser: View {
    let layout: DeviceOrganization
    let selected: String?
    let moving: BookEntry?
    let save: (DeviceOrganization, String?) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var parent: String?
    @State private var editing: DeviceGroup?
    @State private var deleting: DeviceGroup?
    @State private var naming = false
    @State private var name = ""

    private func choose(_ layout: DeviceOrganization, id: String?) {
        var copy = layout
        if let moving { copy.move(moving.code, to: id == "" ? nil : id) }
        save(copy, id)
        dismiss()
    }

    private func edit(_ group: DeviceGroup? = nil, under parent: String? = nil) {
        self.parent = group?.parent ?? parent
        editing = group
        name = group?.name ?? ""
        naming = true
    }

    private var editTitle: LocalizedStringKey {
        if editing != nil { return "Rename group" }
        if parent != nil { return "New subgroup" }
        return "New group"
    }

    @ViewBuilder private func row(_ id: String?, title: Text) -> some View {
        HStack {
            Button { choose(layout, id: id) } label: {
                HStack {
                    title.foregroundStyle(Color.peerInk)
                    Spacer()
                    if id == selected { Image(systemName: "checkmark") }
                }
                .frame(minHeight: 44).contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .accessibilityAddTraits(id == selected ? .isSelected : [])
            if let group = layout.group(id), moving == nil {
                Menu {
                    if layout.path(id).count < DeviceOrganization.maxDepth {
                        Button { edit(under: id) } label: { Label("New subgroup", systemImage: "folder.badge.plus") }
                    }
                    Button { edit(group) } label: { Label("Rename group", systemImage: "pencil") }
                    Button(role: .destructive) { deleting = group } label: { Label("Delete group", systemImage: "trash") }
                } label: {
                    Image(systemName: "ellipsis").toolGlyph().toolTarget()
                }
                .accessibilityLabel("More actions")
                .accessibilityValue(Text(verbatim: layout.fullName(id)))
            }
        }
    }

    var body: some View {
        NavigationStack {
            List {
                if let moving {
                    Section {
                        Text(verbatim: moving.name + " · " + moving.code)
                            .font(.subheadline).foregroundStyle(Color.peerMuted)
                    }
                }
                Section {
                    Button { edit() } label: { Label("New group", systemImage: "folder.badge.plus") }
                    if moving == nil { row(nil, title: Text("All groups")) }
                    row("", title: Text("Ungrouped"))
                    ForEach(layout.ordered) { group in
                        row(group.id, title: Text(verbatim: group.name))
                            .padding(.leading, 14 * CGFloat(layout.path(group.id).count - 1))
                    }
                } footer: {
                    Text("Groups and sorting are saved only on this device.")
                }
            }
            .navigationTitle(moving == nil ? Text("Groups") : Text("Move to group"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .alert(editTitle, isPresented: $naming) {
                TextField("Group name", text: $name)
                Button("Save") {
                    var copy = layout
                    guard let id = copy.save(name, parent: parent, updating: editing?.id) else { return }
                    choose(copy, id: editing == nil ? id : selected)
                }.disabled(!layout.valid(name, parent: parent, updating: editing?.id))
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Use a unique name of 1–40 characters at this level.")
            }
            .alert("Delete group?", isPresented: Binding(get: { deleting != nil },
                   set: { if !$0 { deleting = nil } }), presenting: deleting) { group in
                Button("Delete group", role: .destructive) {
                    var copy = layout
                    copy.remove(group.id)
                    choose(copy, id: selected == group.id ? nil : selected)
                }
                Button("Cancel", role: .cancel) {}
            } message: { group in
                Text(verbatim: layout.fullName(group.id) + "\n") +
                    Text("Devices in this group will be ungrouped. Subgroups move up one level. No devices will be removed.")
            }
        }
        .modifier(PrivacyCover())
    }
}
