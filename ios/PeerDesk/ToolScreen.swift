import SwiftUI

/// Keep one content subtree when moving chrome from above to beside it.
/// Replacing the terminal or browser on rotation loses drafts and local picks.
struct ToolScreen: View {
    @ObservedObject var tool: ToolSession
    let switchTool: (DeviceAction) -> Void
    let done: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var destination: DeviceAction?
    @State private var textSteps = 10
    @State private var hasDraft = false
    @State private var confirm = false
    @State private var switching = false
    @State private var history = false
    @State private var findOutput = false
    @State private var canRecall = false
    @State private var selecting = false
    @State private var importing = false

    private var exitTitle: LocalizedStringKey {
        if tool.action == .terminal {
            return hasDraft ? "Discard unsent input and disconnect?" : "End terminal session?"
        }
        return tool.transfer == nil ? "Disconnect?" : "Stop the transfer and disconnect?"
    }

    var body: some View {
        GeometryReader { proxy in
            let layout = ToolWorkspaceLayout(size: proxy.size, largeType: typeSize >= .xxLarge,
                                             terminal: tool.action == .terminal)
            let axis = layout.leading ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
            axis {
                if layout.leading {
                    rail(layout)
                        .frame(width: layout.barWidth)
                } else {
                    bar.frame(height: 52)
                }
                Rectangle().fill(Color.peerEdge)
                    .frame(width: layout.leading ? 1 : nil, height: layout.leading ? nil : 1)
                VStack(spacing: 0) {
                    if layout.navigation == .fullRail && tool.ready {
                        wideHeader.frame(height: 48)
                        Divider()
                    }
                    content(layout).frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .onChange(of: layout.navigation) { _, _ in switching = false }
        }
        .background(Color.peerSurface)
        .alert("Switch tools and end this session?", isPresented: Binding(
            get: { destination != nil }, set: { if !$0 { destination = nil } }
        ), presenting: destination) { action in
            Button(action.title) { switchTool(action) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            if hasDraft { Text("Unsent input will be discarded.") }
            else { Text(verbatim: tool.device) }
        }
        .alert(exitTitle, isPresented: $confirm) {
            Button("Disconnect", role: .destructive, action: done)
            Button("Cancel", role: .cancel) {}
        }
        .onChange(of: tool.transfer?.id) { _, _ in
            // A completed transfer no longer matches the destructive prompt.
            // A newly active transfer must block any pending switch.
            confirm = false
            destination = nil
            switching = false
        }
        .onChange(of: tool.ended) { _, ended in
            if ended { confirm = false; destination = nil; switching = false }
        }
    }

    @ViewBuilder
    private func content(_ layout: ToolWorkspaceLayout) -> some View {
        if tool.action == .terminal && (tool.ready || (tool.ended && tool.screen != nil)) {
            TerminalScreen(tool: tool, textScale: CGFloat(textSteps) / 10, hasDraft: $hasDraft,
                           finding: $findOutput, canRecall: $canRecall,
                           showIdentity: !layout.leading && layout.contentSize.height >= 420, done: done)
        } else if tool.ended || !tool.ready {
            ScrollView {
                VStack(spacing: 16) {
                    if tool.ended {
                        Label("Session ended", systemImage: "network.slash").font(.headline)
                    } else {
                        ProgressView("Connecting…")
                    }
                    Text(verbatim: tool.device).monospacedDigit().foregroundStyle(Color.peerMuted)
                    if !tool.message.isEmpty && tool.message != String(localized: "Session ended") {
                        Text(verbatim: tool.message).font(.callout)
                    }
                    if tool.ended { Button("Done", action: done).buttonStyle(PeerActionStyle()) }
                }
                .padding(20)
                .frame(maxWidth: .infinity, minHeight: layout.contentSize.height)
            }.scrollBounceBehavior(.basedOnSize)
        } else {
            FileBrowser(tool: tool, split: layout.splitFiles, importing: $importing, history: $history,
                        selecting: $selecting)
        }
    }

    private var bar: some View {
        HStack(spacing: 0) {
            disconnect(labeled: false)
            if tool.ready {
                selector(labeled: !switching && typeSize < .xxLarge)
                Spacer(minLength: 0)
                if switching { tools(labeled: false, captions: typeSize <= .large) }
                else { headerControls(wide: false) }
            } else {
                Text(tool.action.title).font(.headline).lineLimit(1)
                Spacer(minLength: 0)
            }
        }
        .padding(.horizontal, 6)
    }

    private var wideHeader: some View {
        HStack(spacing: 10) {
            if tool.action == .files {
                Text("File manager").font(.headline).lineLimit(1)
                Divider().frame(height: 18)
            }
            Circle().fill(Color.peerSuccess).frame(width: 7, height: 7)
            Text(verbatim: tool.device).font(.subheadline.weight(.medium))
                .lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
            headerControls(wide: true)
        }
        .padding(.leading, 16).padding(.trailing, 8)
    }

    @ViewBuilder
    private func headerControls(wide: Bool) -> some View {
        if tool.action == .terminal {
            if wide && typeSize < .xxLarge {
                Button { textSteps -= 1 } label: { symbol("minus") }
                    .accessibilityLabel("Smaller text").disabled(textSteps <= 8)
                Button { textSteps = 10 } label: {
                    Text(verbatim: "\(Int((CGFloat(textSteps) * 1.3).rounded())) pt")
                        .font(.subheadline.monospacedDigit()).frame(minWidth: 44, minHeight: 44)
                }.accessibilityLabel("Reset text size")
                Button { textSteps += 1 } label: { symbol("plus") }
                    .accessibilityLabel("Larger text").disabled(textSteps >= 18)
            }
            Button { findOutput.toggle() } label: { symbol("magnifyingglass") }
                .accessibilityLabel("Find in terminal").accessibilityIdentifier("terminal.find")
                .disabled(!tool.canType)
            // Let the authenticated shell own history. No command strings
            // are retained locally and menu commands never send a draft.
            Menu {
                Button { if canRecall { _ = tool.input("\u{1b}[A") } } label: {
                    Label("Previous command", systemImage: "arrow.up")
                }
                Button { if canRecall { _ = tool.input("\u{1b}[B") } } label: {
                    Label("Next command", systemImage: "arrow.down")
                }
            } label: { symbol("clock.arrow.circlepath") }
            .accessibilityLabel("Command history").accessibilityIdentifier("terminal.history")
            .disabled(!tool.canType || !canRecall)
            Menu {
                if !wide || typeSize >= .xxLarge { controls(labeled: true) }
                Button { textSteps = 10 } label: { Label("Reset text size", systemImage: "textformat") }
                if wide { disconnect(labeled: true) }
            } label: { symbol("ellipsis") }
            .accessibilityLabel("More actions").accessibilityIdentifier("terminal.options")
        } else {
            controls(labeled: false)
            if tool.folder != nil && !history {
                Button { selecting.toggle() } label: {
                    Text(selecting ? LocalizedStringKey("Done") : "Select").font(.subheadline.weight(.medium))
                        .frame(minWidth: 44, minHeight: 44)
                }.accessibilityIdentifier("files.select").disabled(!tool.canBrowse)
            }
        }
    }

    /// Landscape with the keyboard open can leave fewer than 180 points.
    /// Keep the power button distinct and put only the overflow in a menu.
    private func rail(_ layout: ToolWorkspaceLayout) -> some View {
        VStack(spacing: 2) {
            if tool.ready {
                switch layout.navigation {
                case .menu:
                    if layout.directAlternate {
                        switchButton(tool.action == .terminal ? .files : .terminal, labeled: false)
                    }
                    Menu {
                        controls(labeled: true, inMenu: true)
                        Divider()
                        if layout.directAlternate { switchButton(.desktop, labeled: true) }
                        else { tools(labeled: true) }
                        if !layout.separateDisconnect { disconnect(labeled: true) }
                    } label: { symbol("ellipsis.circle") }
                    .accessibilityLabel("Switch tools")
                    .accessibilityValue(Text(verbatim: tool.device))
                    .accessibilityIdentifier("tool.switch")
                case .compactRail:
                    // Keep the same three tabs in the same positions. The
                    // active tab opens its own controls when height is scarce.
                    ForEach(DeviceAction.allCases) { action in
                        if action == tool.action {
                            Menu { controls(labeled: true, inMenu: true) } label: {
                                selectorIcon
                                    .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 6))
                                    .modifier(SelectionOutline(selected: true))
                            }
                            .accessibilityLabel(Text(action.title))
                            .accessibilityValue(Text(verbatim: tool.device))
                            .accessibilityHint("More actions")
                            .accessibilityAddTraits(.isSelected)
                            .accessibilityIdentifier("tool.controls")
                        } else {
                            switchButton(action, labeled: false)
                        }
                    }
                case .fullRail:
                    tools(labeled: layout.labeled, includeActive: true, captions: layout.captions)
                case .header:
                    EmptyView()
                }
            }
            Spacer(minLength: 0)
            if layout.separateDisconnect || !tool.ready { disconnect(labeled: layout.labeled) }
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .frame(maxHeight: .infinity)
        .background(Color.peerNav)
    }

    private func selector(labeled: Bool) -> some View {
        Button { switching.toggle() } label: {
            HStack(spacing: 5) {
                if labeled {
                    Text(tool.action == .terminal ? LocalizedStringKey("Remote terminal") : "File manager")
                        .font(.headline).lineLimit(1).minimumScaleFactor(0.8)
                    Image(systemName: "chevron.down").font(.caption2.weight(.medium))
                        .foregroundStyle(Color.peerMuted)
                } else { selectorIcon }
            }
            .foregroundStyle(Color.peerInk)
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
        }
        .accessibilityLabel("Switch tools")
        .accessibilityValue(Text(verbatim: tool.device))
        .accessibilityIdentifier("tool.switch")
        .disabled(tool.transfer != nil)
    }

    private var selectorIcon: some View {
        symbol(tool.action.icon)
            .overlay(alignment: .bottomTrailing) {
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .bold)).padding(3)
                    .accessibilityHidden(true).allowsHitTesting(false)
            }
    }

    private func symbol(_ name: String) -> some View {
        Image(systemName: name).toolGlyph()
            .toolTarget()
    }

    @ViewBuilder private func item(_ title: LocalizedStringKey, _ icon: String, labeled: Bool) -> some View {
        if labeled {
            Label {
                Text(title).font(.subheadline.weight(.medium))
                    .frame(maxWidth: .infinity, alignment: .leading)
            } icon: {
                symbol(icon)
            }
            .contentShape(Rectangle())
        } else {
            symbol(icon)
        }
    }

    private func tools(labeled: Bool, includeActive: Bool = false, captions: Bool = false) -> some View {
        ForEach(DeviceAction.allCases) { action in
            if action == tool.action {
                if includeActive {
                    toolLabel(action, labeled: labeled, captions: captions)
                        .foregroundStyle(Color.peerAction)
                        .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 6))
                        .modifier(SelectionOutline(selected: true))
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(Text(action.title))
                        .accessibilityValue(Text(verbatim: tool.device))
                        .accessibilityAddTraits(.isSelected)
                }
            } else {
                switchButton(action, labeled: labeled, captions: captions)
            }
        }
    }

    private func shortTitle(_ action: DeviceAction) -> LocalizedStringKey {
        action == .desktop ? "Desktop" : action.title
    }

    @ViewBuilder
    private func toolLabel(_ action: DeviceAction, labeled: Bool, captions: Bool) -> some View {
        if captions {
            RailCaption(icon: action.icon, title: shortTitle(action), active: action == tool.action)
        } else {
            item(action.title, action.icon, labeled: labeled)
        }
    }

    private func switchButton(_ action: DeviceAction, labeled: Bool, captions: Bool = false) -> some View {
        Button { destination = action } label: {
            toolLabel(action, labeled: labeled, captions: captions)
        }
        .accessibilityLabel(Text(captions ? shortTitle(action) : action.title))
        .accessibilityIdentifier("tool.open." + action.rawValue)
        .disabled(tool.transfer != nil)
    }

    @ViewBuilder
    private func controls(labeled: Bool, inMenu: Bool = false) -> some View {
        if tool.action == .terminal {
            Button { textSteps -= 1 } label: {
                item("Smaller text", "textformat.size.smaller", labeled: labeled)
            }
            .accessibilityLabel("Smaller text")
            .accessibilityValue(Text(verbatim: "\(textSteps * 10)%"))
            .disabled(textSteps <= 8)
            Button { textSteps += 1 } label: {
                item("Larger text", "textformat.size.larger", labeled: labeled)
            }
            .accessibilityLabel("Larger text")
            .accessibilityValue(Text(verbatim: "\(textSteps * 10)%"))
            .disabled(textSteps >= 18)
            if inMenu {
                Button { textSteps = 10 } label: { Label("Reset text size", systemImage: "textformat") }
                Button { findOutput.toggle() } label: { Label("Find in terminal", systemImage: "magnifyingglass") }
                    .disabled(!tool.canType)
                Button { if canRecall { _ = tool.input("\u{1b}[A") } } label: {
                    Label("Previous command", systemImage: "arrow.up")
                }.disabled(!tool.canType || !canRecall)
                Button { if canRecall { _ = tool.input("\u{1b}[B") } } label: {
                    Label("Next command", systemImage: "arrow.down")
                }.disabled(!tool.canType || !canRecall)
            }
        } else {
            let title: LocalizedStringKey = history ? "Back to files" : "Transfers"
            Button { history.toggle() } label: {
                item(title, history ? "arrow.backward" : "clock.arrow.circlepath", labeled: labeled)
            }
            .accessibilityLabel(Text(title))
            .accessibilityIdentifier("files.history")
            if tool.folder != nil && !history && inMenu {
                Button { importing = true } label: {
                    Label("Upload", systemImage: "arrow.up.to.line")
                }
                .accessibilityLabel("Upload")
                .accessibilityHint("Files only shares the item you select. Confirm before uploading.")
                .disabled(!tool.canBrowse)
            }
        }
    }

    private func disconnect(labeled: Bool) -> some View {
        let active = tool.action == .terminal ? tool.canType : tool.ready
        let title: LocalizedStringKey = active ? "Disconnect" : "Close"
        return Button(role: .destructive) {
            // An empty command field can still have a running shell behind it.
            if active && (tool.transfer != nil || tool.action == .terminal) { confirm = true }
            else { done() }
        } label: {
            item(title, labeled ? "power" : "chevron.backward", labeled: labeled)
                .foregroundStyle(labeled ? Color.peerDanger : Color.peerMuted)
        }
        .accessibilityLabel(Text(title))
    }
}

/// Long messages can be read in full without pushing the work off screen.
struct ToolNotice: View {
    let message: String
    @Binding var expanded: Bool
    var compact = false

    var body: some View {
        Button { expanded = true } label: {
            HStack(spacing: 0) {
                Image(systemName: compact ? "exclamationmark.triangle" : "info.circle")
                    .toolGlyph().toolTarget()
                if !compact {
                    Text(verbatim: message).font(.footnote).lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Image(systemName: "chevron.forward").font(.caption).padding(.horizontal, 12)
                }
            }.contentShape(Rectangle())
        }
        .foregroundStyle(compact ? Color.peerDanger : Color.peerAction)
        .accessibilityLabel(Text(verbatim: message))
        .accessibilityIdentifier("tool.message")
    }
}
