import SwiftUI
import UIKit

struct TerminalScreen: View {
    @ObservedObject var tool: ToolSession
    let textScale: CGFloat
    @Binding var hasDraft: Bool
    let done: () -> Void
    @State private var showMessage = false
    @State private var draft = ""
    @State private var hidden = false
    @State private var followNextFrame = false
    @FocusState private var typing: Bool
    @Environment(\.scenePhase) private var scene
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .body) private var baseSize: CGFloat = 14
    private var size: CGFloat { max(11, baseSize * textScale) }

    private var status: String {
        guard tool.ended else { return tool.message }
        let title = String(localized: "Session ended")
        return tool.message.isEmpty || tool.message == title ? title : title + " · " + tool.message
    }

    var body: some View {
        GeometryReader { geometry in
            let font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
            let cell = CGSize(width: ("M" as NSString).size(withAttributes: [.font: font]).width,
                              height: font.lineHeight)
            let layout = TerminalLayout(size: geometry.size, lineHeight: cell.height,
                                        largeType: typeSize >= .xxLarge, notice: !tool.message.isEmpty)
            VStack(spacing: 0) {
                display(font: font, cell: cell, inset: layout.inset)
                if tool.ended {
                    HStack(spacing: 4) {
                        ToolNotice(message: status, expanded: $showMessage)
                        Button("Done", action: done).buttonStyle(PeerActionStyle())
                            .accessibilityIdentifier("terminal.done")
                    }
                    .padding(.trailing, 8).padding(.vertical, 4)
                } else {
                    if !tool.message.isEmpty && !layout.inlineNotice {
                        ToolNotice(message: tool.message, expanded: $showMessage)
                    }
                    Group {
                        if layout.separateKeys { shortcuts }
                        Divider()
                        inputRow(layout)
                    }
                    .disabled(!tool.canType)
                }
            }
        }
        .background(Color.peerSurface)
        .privacySensitive()
        .alert(Text(verbatim: status), isPresented: $showMessage) {
            Button("Done", role: .cancel) { tool.dismissNotice() }
        }
        .onChange(of: draft.isEmpty) { _, empty in hasDraft = !empty }
        .onChange(of: tool.ended) { _, ended in
            if ended {
                typing = false
                draft = ""
                hasDraft = false
                showMessage = false
                followNextFrame = false
            }
        }
        .onDisappear { draft = ""; hasDraft = false }
    }

    private func inputRow(_ layout: TerminalLayout) -> some View {
        HStack(spacing: 4) {
            if layout.inlineNotice {
                ToolNotice(message: tool.message, expanded: $showMessage, compact: true)
            }
            if let width = layout.inlineKeys {
                keyStrip.frame(width: width)
                Divider().frame(height: 24)
            } else if !layout.separateKeys {
                Menu { keyButtons } label: {
                    Image(systemName: "keyboard").toolGlyph().toolTarget()
                }
                .accessibilityLabel("Keyboard shortcuts")
                .accessibilityIdentifier("terminal.keys")
            }
            commandField
            if !layout.separateKeys && typing { hideKeyboard }
            Button { submit() } label: {
                Image(systemName: "arrow.turn.down.left").toolGlyph().toolTarget()
                    .foregroundStyle(Color.peerOnPrimary)
                    .background(Color.peerPrimary, in: RoundedRectangle(cornerRadius: 6))
            }.accessibilityLabel("Send").accessibilityIdentifier("terminal.send")
        }
        .padding(.horizontal, 6).padding(.vertical, 4)
    }

    private var commandField: some View {
        HStack(spacing: 0) {
            Group {
                if hidden { SecureField("Hidden input", text: $draft) }
                else { TextField("Command or input", text: $draft) }
            }
            .accessibilityIdentifier("terminal.input")
            .textInputAutocapitalization(.never).autocorrectionDisabled()
            .font(.body.monospaced()).focused($typing).submitLabel(.send)
            .padding(.leading, 10).frame(minHeight: 44)
            .onSubmit {
                submit()
                restoreKeyboard()
            }
            Button {
                let restore = typing
                hidden.toggle()
                if restore { restoreKeyboard() }
            } label: {
                Image(systemName: hidden ? "eye" : "eye.slash")
                    .toolGlyph()
                    .foregroundStyle(hidden ? Color.peerAction : Color.peerMuted)
                    .toolTarget()
            }
            .accessibilityLabel(hidden ? Text("Show input") : Text("Hide input"))
        }
        .inputSurface(focused: typing, inset: true)
    }

    private func display(font: UIFont, cell: CGSize, inset: CGFloat) -> some View {
        GeometryReader { geometry in
            let available = CGSize(width: max(0, geometry.size.width - 2 * inset),
                                   height: max(0, geometry.size.height - 2 * inset))
            let grid = TerminalGrid(available: available, cell: cell)
            let cursor = tool.ended ? nil : tool.screen?.cursor(cell: cell)
            ScrollViewReader { scroller in
                ScrollView([.horizontal, .vertical]) {
                    ZStack(alignment: .topLeading) {
                        Text(verbatim: tool.screen?.text ?? "")
                            .font(.system(size: font.pointSize, design: .monospaced)).fixedSize()
                            .foregroundStyle(Color.terminalInk).textSelection(.enabled)
                        if let cursor {
                            Rectangle().fill(Color.terminalCursor)
                                .frame(width: cursor.width, height: 2)
                                .id("cursor")
                                .frame(width: cursor.maxX, height: cursor.maxY, alignment: .bottomTrailing)
                                .allowsHitTesting(false).accessibilityHidden(true)
                        }
                    }
                    .frame(minWidth: available.width, minHeight: available.height, alignment: .topLeading)
                    .padding(inset)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Color.terminalBackground)
                .accessibilityIdentifier("terminal.viewport")
                .overlay {
                    if tool.screen == nil && !tool.ended {
                        HStack(spacing: 10) {
                            ProgressView().tint(Color.terminalCursor)
                            if geometry.size.height >= 80 {
                                Text("Opening terminal…").font(.callout).foregroundStyle(Color.terminalInk)
                            }
                        }
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Opening terminal…")
                        .accessibilityIdentifier("terminal.opening")
                    }
                }
                .scrollDismissesKeyboard(.interactively)
                // One shortcut or Send also reveals the next prompt when the
                // keyboard is down. Leave users free to inspect output after it.
                .onChange(of: tool.screen) { previous, _ in
                    guard let cursor else { return }
                    let prior = previous?.cursor(cell: cell)
                    if followNextFrame || prior == nil || (typing && prior != cursor) {
                        scroller.scrollTo("cursor")
                    }
                    followNextFrame = false
                }
                .task(id: tool.canType ? grid : nil) {
                    guard tool.canType else { return }
                    // Ignore intermediate keyboard animation frames.
                    try? await Task.sleep(for: .milliseconds(90))
                    guard !Task.isCancelled else { return }
                    tool.resize(grid)
                    if cursor != nil { scroller.scrollTo("cursor") }
                }
            }
        }
    }

    private var hideKeyboard: some View {
        Button { typing = false } label: {
            Image(systemName: "keyboard.chevron.compact.down").toolGlyph().toolTarget()
        }
        .accessibilityLabel("Hide keyboard")
        .accessibilityIdentifier("terminal.hideKeyboard")
    }

    private var shortcuts: some View {
        HStack(spacing: 4) {
            keyStrip
            if typing { hideKeyboard }
        }.padding(.horizontal, 8).padding(.vertical, 4)
    }

    private var keyStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) { keyButtons }
        }
        .fixedSize(horizontal: false, vertical: true)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    @ViewBuilder private var keyButtons: some View {
        key("Esc", "\u{1b}")
        key("Tab", "\t")
        key("Ctrl+C", "\u{03}")
        key("←", "\u{1b}[D")
        key("↑", "\u{1b}[A")
        key("↓", "\u{1b}[B")
        key("→", "\u{1b}[C")
        key("⌫", "\u{7f}")
        key("Ctrl+D", "\u{04}")
    }

    private func key(_ label: String, _ code: String) -> some View {
        Button { submit(code) } label: {
            Text(verbatim: label).font(.subheadline.monospaced().weight(.medium)).lineLimit(1)
                .frame(minWidth: 32, minHeight: 44)
                .padding(.horizontal, 8)
                .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.peerMuted.opacity(0.24)).allowsHitTesting(false))
        }.buttonStyle(.plain).accessibilityLabel(shortcutName(label))
    }

    private func submit(_ shortcut: String? = nil) {
        let input = TerminalInput(draft: draft, hidden: hidden, shortcut: shortcut)
        let sent = tool.input(input.payload)
        if sent { followNextFrame = true }
        if input.clearsDraft(sent: sent) { draft = "" }
    }

    // Changing field type rebuilds the native text field. Restore focus only
    // for an active editor, never for a shortcut tapped over the full screen.
    private func restoreKeyboard() {
        Task { @MainActor in
            await Task.yield()
            if scene == .active && tool.canType { typing = true }
        }
    }
}
