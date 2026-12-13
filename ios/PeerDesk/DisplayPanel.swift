import SwiftUI

struct DisplayPanel: View {
    @ObservedObject var session: Session
    @Environment(\.dismiss) private var dismiss
    @State private var rejected = false

    private var controls: SessionControls { session.controls }

    var body: some View {
        NavigationStack {
            Form {
                if controls.restoreFailed {
                    Section {
                        Label("Some display settings could not be restored.", systemImage: "exclamationmark.circle")
                            .foregroundStyle(.orange)
                        Button("Retry") { session.restoreDisplay(retry: true) }
                            .frame(minHeight: 44)
                    }
                }
                inputSection
                if let monitors = controls.monitors { monitorSection(monitors) }
                if controls.available.picture {
                    Section {
                        option("Usage mode", icon: "slider.horizontal.3", controls.mode, DisplayChange.mode)
                        option("Quality", icon: "photo", controls.quality, DisplayChange.quality)
                    } footer: {
                        if controls.mode == .design {
                            Text("Design favors detail at up to 30 fps. Switch to Everyday to restore your frame rate preference.")
                        }
                        Text("Auto uses the remote quality setting. Smooth saves data. Original still uses lossy compression.")
                    }
                }
                if controls.available.resolution || controls.available.fps {
                    Section {
                        if controls.available.resolution {
                            option("Resolution limit", icon: "display", controls.resolution, DisplayChange.resolution)
                        }
                        if controls.available.fps {
                            if controls.available.picture && controls.mode == .design {
                                LabeledContent {
                                    Text(verbatim: FrameRate.fps30.title)
                                } label: {
                                    Label("Frame rate limit", systemImage: "speedometer")
                                }
                                .frame(minHeight: 44)
                            } else {
                                option("Frame rate limit", icon: "speedometer", controls.frameRate, DisplayChange.frameRate)
                            }
                        }
                    } footer: {
                        Text("These limits only affect the stream. Actual values depend on the network and both devices.")
                    }
                }
                if controls.canResetDisplay {
                    Section {
                        Button {
                            if !session.resetDisplay() { rejected = true }
                        } label: {
                            Label("Restore automatic settings", systemImage: "arrow.counterclockwise")
                                .frame(minHeight: 44)
                        }
                    } footer: {
                        Text("Resets available display options for this computer only.")
                    }
                }
                Section {
                    Label {
                        Text(verbatim: session.metrics).font(.callout.monospacedDigit())
                    } icon: {
                        Image(systemName: "waveform.path.ecg").foregroundStyle(.mint)
                    }
                    .accessibilityElement(children: .combine)
                } header: {
                    Text("Live connection")
                } footer: {
                    if controls.remembersDisplay && (controls.available.picture || controls.available.fps || controls.available.resolution) {
                        Text("Display choices are saved here for this computer. View only lasts until you disconnect.")
                    } else {
                        Text("Preferences last until you disconnect.")
                    }
                }
            }
            .navigationTitle("Display and control")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .alert("Couldn’t change session settings", isPresented: $rejected) {
                Button("OK", role: .cancel) {}
            } message: {
                Text("Check the current settings and try again.")
            }
        }
        .tint(.cyan)
        .preferredColorScheme(.dark)
        .presentationDragIndicator(.visible)
    }

    private func monitorSection(_ list: MonitorList) -> some View {
        Section {
            NavigationLink {
                List {
                    Section {
                        ForEach(Array(list.screens.enumerated()), id: \.offset) { index, screen in
                            monitorRow(screen, index: index, list: list)
                        }
                    } footer: {
                        if controls.access == .control {
                            Text("Switching reconnects the session. Tap the target window before typing.")
                        } else {
                            Text("Switching reconnects the session.")
                        }
                    }
                }
                .navigationTitle("Switch display")
            } label: {
                Label {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Switch display")
                        Text("Viewing display \(list.active + 1) of \(list.screens.count)")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                } icon: {
                    Image(systemName: "rectangle.on.rectangle")
                }
                .frame(minHeight: 44)
            }
        }
    }

    private func monitorRow(_ screen: MonitorList.Screen, index: Int, list: MonitorList) -> some View {
        let active = index == list.active
        return Button {
            if session.selectMonitor(generation: list.generation, index: index) {
                dismiss()
            } else {
                rejected = true
            }
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Display \(index + 1)").foregroundStyle(.primary)
                    Text(verbatim: "\(screen.width) × \(screen.height)  ·  X \(screen.x)  Y \(screen.y)")
                        .font(.footnote.monospacedDigit()).foregroundStyle(.secondary)
                }
                Spacer(minLength: 4)
                if active {
                    Image(systemName: "checkmark").foregroundStyle(.cyan)
                        .accessibilityHidden(true)
                }
            }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(active)
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private var inputSection: some View {
        Section {
            switch controls.access {
            case .restricted, .pending:
                AccessLabel(access: controls.access)
                    .frame(minHeight: 44)
            case .control, .viewOnly:
                Toggle(isOn: Binding(
                    get: { controls.access == .viewOnly },
                    set: { if !session.setViewOnly($0) { rejected = true } }
                )) {
                    Label("View only", systemImage: "eye")
                }
                .frame(minHeight: 44)
            }
        } footer: {
            switch controls.access {
            case .pending:
                Text("Input is paused until the remote computer confirms access.")
            case .restricted:
                Text("Only the remote computer can allow control. You can still pinch to zoom and swipe to pan.")
            case .control, .viewOnly:
                Text("View only pauses remote input. You can still pinch to zoom and swipe to pan.")
            }
        }
    }

    private func option<Value: DisplayOption>(
        _ title: LocalizedStringKey, icon: String, _ current: Value, _ change: @escaping (Value) -> DisplayChange
    ) -> some View {
        let selection = Binding(get: { current }, set: { next in
            if !session.changeDisplay(change(next)) { rejected = true }
        })
        return Menu {
            Picker(title, selection: selection) {
                ForEach(Array(Value.allCases), id: \.self) { value in
                    Text(verbatim: value.title).tag(value)
                }
            }
            .pickerStyle(.inline)
        } label: {
            let label = Label(title, systemImage: icon).foregroundStyle(.primary)
            let value = HStack(spacing: 6) {
                Text(verbatim: current.title).monospacedDigit()
                Image(systemName: "chevron.up.chevron.down").font(.caption.bold())
            }
            ViewThatFits(in: .horizontal) {
                HStack {
                    label.fixedSize()
                    Spacer(minLength: 8)
                    value.fixedSize()
                }
                VStack(alignment: .leading, spacing: 6) {
                    label
                    value
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .accessibilityLabel(Text(title))
        .accessibilityValue(Text(verbatim: current.title))
    }
}

struct AccessLabel: View {
    let access: RemoteAccess

    var body: some View {
        switch access {
        case .control:
            EmptyView()
        case .viewOnly:
            Label("View only", systemImage: "eye.fill").foregroundStyle(.cyan)
        case .restricted:
            Label("View only · host", systemImage: "lock.fill").foregroundStyle(.orange)
        case .pending:
            Label("Checking access…", systemImage: "hourglass").foregroundStyle(.secondary)
        }
    }
}

private protocol DisplayOption: CaseIterable, Hashable {
    var title: String { get }
}

extension FrameRate: DisplayOption {
    var title: String { self == .auto ? String(localized: "Auto") : "\(rawValue) fps" }
}

extension StreamResolution: DisplayOption {
    var title: String {
        switch self {
        case .auto: String(localized: "Fit screen")
        case .native: String(localized: "Remote native")
        default: "\(rawValue)p"
        }
    }
}

extension PictureQuality: DisplayOption {
    var title: String {
        switch self {
        case .auto: String(localized: "Auto")
        case .smooth: String(localized: "Smooth")
        case .hd: String(localized: "HD")
        case .ultra: String(localized: "Ultra HD")
        case .original: String(localized: "Original")
        }
    }
}

extension PictureMode: DisplayOption {
    var title: String { self == .design ? String(localized: "Design") : String(localized: "Everyday") }
}
