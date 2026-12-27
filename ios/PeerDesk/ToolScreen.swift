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
    @State private var importing = false

    private var exitTitle: LocalizedStringKey {
        if tool.action == .terminal {
            return hasDraft ? "Discard unsent input and disconnect?" : "End terminal session?"
        }
        return tool.transfer == nil ? "Disconnect?" : "Stop the transfer and disconnect?"
    }

    var body: some View {
        GeometryReader { proxy in
            let layout = ToolWorkspaceLayout(size: proxy.size, largeType: typeSize >= .xxLarge)
            let axis = layout.leading ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
            axis {
                if layout.leading {
                    rail(layout)
                        .frame(width: layout.barWidth)
                } else {
                    bar.frame(height: 52)
                }
                Rectangle().fill(Color(uiColor: .separator))
                    .frame(width: layout.leading ? 1 : nil, height: layout.leading ? nil : 1)
                content(layout).frame(maxWidth: .infinity, maxHeight: .infinity)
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
            TerminalScreen(tool: tool, textScale: CGFloat(textSteps) / 10, hasDraft: $hasDraft, done: done)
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
            FileBrowser(tool: tool, split: layout.splitFiles, importing: $importing, history: $history)
        }
    }

    private var bar: some View {
        HStack(spacing: 4) {
            if tool.ready {
                selector(labeled: !switching && typeSize < .xxLarge)
                Spacer(minLength: 0)
                if switching { tools(labeled: false, captions: typeSize <= .large) }
                else { controls(labeled: false) }
            } else {
                Label(tool.action.title, systemImage: tool.action.icon)
                    .font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
            }
            disconnect(labeled: false)
        }
        .padding(.horizontal, 8)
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
                    if layout.labeled {
                        Text(verbatim: tool.device).font(.subheadline.monospacedDigit())
                            .foregroundStyle(Color.peerMuted).frame(minHeight: 44)
                    }
                    tools(labeled: layout.labeled, includeActive: true, captions: layout.captions)
                    Divider().padding(.vertical, 4)
                    controls(labeled: layout.labeled)
                case .header:
                    EmptyView()
                }
            }
            Spacer(minLength: 0)
            if layout.separateDisconnect || !tool.ready { disconnect(labeled: layout.labeled) }
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .frame(maxHeight: .infinity)
        .background(Color.peerInset)
    }

    private func selector(labeled: Bool) -> some View {
        Button { switching.toggle() } label: {
            ViewThatFits(in: .horizontal) {
                if labeled {
                    HStack(spacing: 6) {
                        Image(systemName: tool.action.icon)
                        VStack(alignment: .leading, spacing: 0) {
                            Text(tool.action.title).font(.subheadline.weight(.semibold))
                            Text(verbatim: tool.device).font(.caption.monospacedDigit())
                                .foregroundStyle(Color.peerMuted)
                        }
                        Image(systemName: "chevron.down").font(.caption)
                    }
                    .fixedSize()
                    .padding(.horizontal, 6).frame(minHeight: 44)
                }
                if switching { symbol("chevron.backward") }
                else { selectorIcon }
            }
            .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 6))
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
        } else {
            let title: LocalizedStringKey = history ? "Back to files" : "Transfers"
            Button { history.toggle() } label: {
                item(title, history ? "arrow.backward" : "clock.arrow.circlepath", labeled: labeled)
            }
            .accessibilityLabel(Text(title))
            .accessibilityIdentifier("files.history")
            if tool.folder != nil && !history {
                Button { importing = true } label: {
                    if inMenu {
                        Label("Upload", systemImage: "arrow.up.to.line")
                    } else {
                        item("Upload", "arrow.up.to.line", labeled: labeled)
                            .foregroundStyle(Color.peerOnPrimary)
                            .background(Color.peerPrimary, in: RoundedRectangle(cornerRadius: 6))
                            .opacity(tool.canBrowse ? 1 : 0.5)
                    }
                }
                .accessibilityLabel("Upload")
                .accessibilityHint("Choose a file")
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
            item(title, active ? "power" : "xmark", labeled: labeled)
                .foregroundStyle(active ? Color.peerDanger : Color.peerAction)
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
