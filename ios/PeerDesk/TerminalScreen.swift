import SwiftUI
import UIKit

struct TerminalScreen: View {
    @ObservedObject var tool: ToolSession
    let textScale: CGFloat
    @Binding var hasDraft: Bool
    @Binding var finding: Bool
    @Binding var canRecall: Bool
    let showIdentity: Bool
    @State private var query = ""
    @State private var hitIndex = 0
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var searchFocus: Bool
    let done: () -> Void
    @State private var showMessage = false
    @State private var draft = ""
    @State private var proposedPaste: String?
    @State private var hidden = false
    @State private var reading = false
    @State private var typing = false
    @State private var composing = false
    @State private var caret = CGRect.zero
    @FocusState private var privateFocus: Bool
    @ScaledMetric(relativeTo: .body) private var baseSize: CGFloat = 13
    private var size: CGFloat { max(11, baseSize * textScale) }
    private var editing: Bool { hidden ? privateFocus : typing }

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
            let layout = TerminalLayout(size: geometry.size, notice: !tool.message.isEmpty)
            let matches = TerminalMatches(text: tool.screen?.text ?? "", query: finding ? query : "", index: hitIndex)
            VStack(spacing: 0) {
                if finding {
                    searchBar(matches, width: geometry.size.width)
                } else if showIdentity && !editing {
                    HStack(spacing: 9) {
                        Circle().fill(tool.ended ? Color.peerMuted : Color.peerSuccess).frame(width: 7, height: 7)
                        Text(verbatim: tool.device).font(.subheadline.weight(.medium))
                            .lineLimit(1).truncationMode(.middle)
                        Divider().frame(height: 16)
                        Text(verbatim: "Shell").font(.footnote).foregroundStyle(Color.peerMuted)
                        Spacer(minLength: 0)
                    }.padding(.horizontal, 16).frame(height: 44).background(Color.peerNav)
                }
                HStack(spacing: 0) {
                    display(font: font, cell: cell, inset: layout.inset, matches: matches)
                    if layout.sideKeys && !finding && !tool.ended {
                        sideKeys(layout).disabled(!tool.canType)
                    }
                }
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
                    if !finding && !layout.sideKeys { shortcuts(layout).disabled(!tool.canType) }
                }
            }
        }
        .background(Color.peerSurface)
        .privacySensitive()
        .alert(Text(verbatim: status), isPresented: $showMessage) {
            Button("Done", role: .cancel) { tool.dismissNotice() }
        }
        .alert("Check pasted text", isPresented: Binding(get: { proposedPaste != nil },
                                                         set: { if !$0 { proposedPaste = nil } }),
               presenting: proposedPaste) { text in
            Button("Insert") { if tool.canType && !hidden { draft = text } }
            Button("Cancel", role: .cancel) {}
        } message: { text in Text(verbatim: text) }
        .onChange(of: draft.isEmpty && !composing && !hidden && !finding, initial: true) { _, allowed in
            canRecall = allowed
        }
        .onChange(of: query) { _, _ in hitIndex = 0 }
        .onChange(of: finding) { _, active in
            if active { setKeyboard(false) } else { query = "" }
            searchFocus = active
        }
        .onChange(of: draft.isEmpty) { _, empty in hasDraft = !empty }
        .onChange(of: tool.ended) { _, ended in
            if ended {
                setKeyboard(false)
                draft = ""
                finding = false
                proposedPaste = nil
                hasDraft = false
                showMessage = false
                reading = false
            }
        }
        .onDisappear { draft = ""; proposedPaste = nil; hasDraft = false }
    }

    private func output(_ matches: TerminalMatches) -> Text {
        guard !matches.ranges.isEmpty else { return Text(verbatim: matches.text) }
        var result = AttributedString(matches.text)
        for (index, hit) in matches.ranges.enumerated() {
            guard let range = Range(hit, in: result) else { continue }
            result[range].backgroundColor = index == matches.index
                ? Color(red: 1, green: 0.82, blue: 0.47)
                : Color(red: 0.67, green: 0.78, blue: 0.98)
            result[range].foregroundColor = Color.black
        }
        return Text(result)
    }

    private func searchBar(_ matches: TerminalMatches, width: CGFloat) -> some View {
        let arrows = width >= 320 && typeSize < .xxLarge && matches.ranges.count > 1
        return HStack(spacing: 4) {
            if width >= 375 && !typeSize.isAccessibilitySize {
                Image(systemName: "magnifyingglass").foregroundStyle(Color.peerMuted).accessibilityHidden(true)
            }
            TextField("Find in terminal", text: $query)
                .focused($searchFocus).autocorrectionDisabled().textInputAutocapitalization(.never)
                .submitLabel(.search).onSubmit {
                    hitIndex = matches.step(back: false)
                    searchFocus = false
                }
                .accessibilityIdentifier("terminal.query")
            if !query.isEmpty {
                if width >= 280 && !typeSize.isAccessibilitySize {
                    let current = matches.active == nil ? 0 : matches.index + 1
                    Text(verbatim: "\(current) / \(matches.ranges.count)")
                        .font(.caption.monospacedDigit()).lineLimit(1)
                        .foregroundStyle(matches.active == nil ? Color.peerDanger : Color.peerMuted)
                        .accessibilityIdentifier("terminal.matchCount")
                }
                if arrows {
                    Button { hitIndex = matches.step(back: true) } label: {
                        Image(systemName: "chevron.up").toolTarget()
                    }.accessibilityLabel("Previous match")
                    Button { hitIndex = matches.step(back: false) } label: {
                        Image(systemName: "chevron.down").toolTarget()
                    }.accessibilityLabel("Next match")
                } else {
                    Button { query = "" } label: { Image(systemName: "xmark.circle.fill").toolTarget() }
                        .accessibilityLabel("Clear search")
                }
            }
            Button { finding = false } label: {
                Image(systemName: "xmark").toolTarget()
            }.accessibilityLabel("Done")
        }
        .padding(.leading, 12).padding(.trailing, 4).frame(minHeight: 46).background(Color.peerNav)
    }

    private func matchOrigin(_ matches: TerminalMatches, font: UIFont) -> CGPoint? {
        guard let active = matches.active else { return nil }
        let prefix = matches.text[..<active.lowerBound]
        let row = prefix.lazy.filter(\.isNewline).count
        let lastLine = prefix.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).last ?? ""
        let x = (String(lastLine) as NSString).size(withAttributes: [.font: font]).width
        return CGPoint(x: x, y: CGFloat(row) * font.lineHeight)
    }

    private func setKeyboard(_ show: Bool) {
        typing = show && tool.canType && !hidden
        privateFocus = show && tool.canType && hidden
    }

    @ViewBuilder
    private func editor(font: UIFont, cell: CGSize, origin: CGPoint, width: CGFloat) -> some View {
        if hidden {
            SecureField("", text: $draft)
                .accessibilityLabel("Hidden input")
                .accessibilityIdentifier("terminal.input")
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .font(Font(font)).foregroundStyle(Color.terminalInk).tint(Color.terminalCursor)
                .focused($privateFocus)
                .onSubmit { submit() }
                .frame(width: max(cell.width, width - origin.x), height: cell.height)
                .padding(.leading, origin.x)
                .padding(.top, origin.y)
        } else {
            TerminalEditor(text: $draft, focused: $typing, caret: $caret, composing: $composing,
                           font: font, lead: origin.x, lineHeight: cell.height,
                           submit: { submit($0) }, preview: { proposedPaste = $0 })
                .frame(width: width)
                .padding(.top, origin.y)
        }
    }

    private func display(font: UIFont, cell: CGSize, inset: CGFloat, matches: TerminalMatches) -> some View {
        GeometryReader { geometry in
            let available = CGSize(width: max(0, geometry.size.width - 2 * inset),
                                   height: max(0, geometry.size.height - 2 * inset))
            let grid = TerminalGrid(available: available, cell: cell)
            let origin = tool.screen.map { TerminalLayout.insertion(screen: $0, available: available, cell: cell) } ?? .zero
            let point = typing ? CGPoint(x: max(0, caret.minX), y: origin.y + max(0, caret.minY)) : origin
            let target = matchOrigin(matches, font: font)
            ScrollViewReader { scroller in
                ScrollView([.horizontal, .vertical]) {
                    ZStack(alignment: .topLeading) {
                        output(matches)
                            .font(Font(font)).fixedSize()
                            .foregroundStyle(Color.terminalInk).textSelection(.enabled)
                        if let target {
                            Color.clear.frame(width: cell.width, height: cell.height)
                                .accessibilityHidden(true).allowsHitTesting(false)
                                .id("terminal.match").padding(.leading, target.x).padding(.top, target.y)
                        }
                        if tool.canType {
                            editor(font: font, cell: cell, origin: origin, width: available.width)
                                .allowsHitTesting(!finding)
                            Rectangle()
                                .fill(!editing && draft.isEmpty && tool.screen?.cursorVisible == true
                                      ? Color.terminalCursor : Color.clear)
                                .frame(width: cell.width, height: cell.height)
                                .id("cursor")
                                .padding(.leading, min(max(0, available.width - cell.width), point.x))
                                .padding(.top, point.y)
                                .allowsHitTesting(false).accessibilityHidden(true)
                        }
                    }
                    .frame(minWidth: available.width, minHeight: available.height, alignment: .topLeading)
                    .padding(inset)
                    .id("terminal.contents")
                    .background(GeometryReader { box in
                        Color.clear.preference(key: TerminalBounds.self,
                            value: box.frame(in: .named("terminal.viewport")))
                    })
                    .contentShape(Rectangle())
                    .simultaneousGesture(TapGesture().onEnded {
                        if finding { finding = false }
                        reading = false
                        if !editing { setKeyboard(true) }
                        scroller.scrollTo("cursor")
                    })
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
                .coordinateSpace(name: "terminal.viewport")
                .scrollIndicators(.hidden, axes: .vertical)
                .modifier(TerminalScrollBar(scroller: scroller, reading: $reading,
                                            finding: finding, height: geometry.size.height))
                .scrollDismissesKeyboard(.interactively)
                .onChange(of: target) { _, point in
                    if point != nil { scroller.scrollTo("terminal.match") }
                }
                .onChange(of: finding) { _, active in
                    if !active { reading = false; scroller.scrollTo("cursor") }
                }
                .onChange(of: draft) { _, _ in
                    if !finding { reading = false; scroller.scrollTo("cursor") }
                }
                .onChange(of: point) { _, _ in
                    if !reading && !finding { scroller.scrollTo("cursor") }
                }
                .task(id: tool.canType ? grid : nil) {
                    guard tool.canType else { return }
                    // Ignore intermediate keyboard animation frames.
                    try? await Task.sleep(for: .milliseconds(90))
                    guard !Task.isCancelled else { return }
                    tool.resize(grid)
                    if !finding && !reading { scroller.scrollTo("cursor") }
                }
            }
        }
    }

    private func shortcuts(_ layout: TerminalLayout) -> some View {
        HStack(spacing: 4) {
            if layout.inlineNotice {
                ToolNotice(message: tool.message, expanded: $showMessage, compact: true)
            }
            ControlStrip(spacing: 4) { keyButtons }
                .frame(height: 44)
                .disabled(composing)
            Divider().frame(height: 22)
            toggleMask
            toggleKeyboard
        }
        .padding(.horizontal, 8)
        .frame(height: layout.stripHeight)
        .overlay(alignment: .top) { Divider() }
    }

    private var toggleMask: some View {
        Button {
            let restore = editing
            setKeyboard(false)
            hidden.toggle()
            if restore { setKeyboard(true) }
        } label: {
            Image(systemName: hidden ? "eye" : "eye.slash")
                .toolGlyph().foregroundStyle(hidden ? Color.peerAction : Color.peerMuted).toolTarget()
        }
        .accessibilityLabel(hidden ? Text("Show input") : Text("Hide input"))
        .disabled(composing)
    }

    private var toggleKeyboard: some View {
        Button { setKeyboard(!editing) } label: {
            Image(systemName: editing ? "keyboard.chevron.compact.down" : "keyboard")
                .toolGlyph().toolTarget()
                .foregroundStyle(editing ? Color.peerAction : Color.peerMuted)
                .background(editing ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 8))
        }
        .accessibilityLabel(editing ? Text("Hide keyboard") : Text("Keyboard"))
        .accessibilityIdentifier(editing ? "terminal.hideKeyboard" : "terminal.keyboard")
    }

    private func sideKeys(_ layout: TerminalLayout) -> some View {
        VStack(spacing: 0) {
            ScrollView(.vertical) {
                VStack(spacing: 0) {
                    if layout.inlineNotice {
                        ToolNotice(message: tool.message, expanded: $showMessage, compact: true)
                    }
                    toggleMask
                    keyButtons
                }
                .disabled(composing)
            }
            .scrollIndicatorsFlash(onAppear: true)
            toggleKeyboard
        }
        .frame(width: 60)
        .overlay(alignment: .leading) { Divider() }
    }

    @ViewBuilder private var keyButtons: some View {
        key("Esc", "\u{1b}")
        key("Tab", "\t")
        key("Ctrl+C", "\u{03}")
        key("←", "\u{1b}[D")
        key("↑", "\u{1b}[A")
        key("↓", "\u{1b}[B")
        key("→", "\u{1b}[C")
        key("Home", "\u{1b}[H")
        key("End", "\u{1b}[F")
        key("⌫", "\u{7f}")
        key("Ctrl+L", "\u{0c}")
        key("Ctrl+D", "\u{04}")
        key("Enter ↵", nil)
    }

    private func key(_ label: String, _ code: String?) -> some View {
        Button { submit(code) } label: {
            Text(verbatim: label).font(.subheadline.weight(.medium)).lineLimit(1).minimumScaleFactor(0.7)
                .foregroundStyle(Color.peerInk)
                .padding(.horizontal, 9).frame(minWidth: 40, minHeight: 38)
                .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.peerLine).allowsHitTesting(false))
                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(shortcutName(label))
    }

    private func submit(_ shortcut: String? = nil) {
        guard tool.canType, !composing else { return }
        let input = TerminalInput(draft: draft, hidden: hidden, shortcut: shortcut)
        let sent = tool.input(input.payload)
        if sent { reading = false }
        if input.clearsDraft(sent: sent) { draft = "" }
    }
}

private struct TerminalBounds: PreferenceKey {
    static let defaultValue = CGRect.zero
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = nextValue() }
}

// Keep measuring scroll offsets local to the indicator. Scrolling should not
// rebuild the highlighted transcript or replace the editor and its IME state.
private struct TerminalScrollBar: ViewModifier {
    let scroller: ScrollViewProxy
    @Binding var reading: Bool
    let finding: Bool
    let height: CGFloat
    @State private var bounds = CGRect.zero
    @State private var dragOrigin: CGFloat?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .onPreferenceChange(TerminalBounds.self) { rect in
                bounds = rect
                if rect.maxY <= height + 2 && dragOrigin == nil { reading = false }
            }
            .simultaneousGesture(DragGesture(minimumDistance: 6).onChanged { drag in
                if drag.translation.height > abs(drag.translation.width) && bounds.height > height {
                    reading = true
                }
            })
            .overlay(alignment: .trailing) {
                if height > 0 && bounds.height > height + 2 { handle }
            }
            .overlay(alignment: .bottomTrailing) {
                if reading && !finding && bounds.maxY > height + 2 {
                    Button {
                        reading = false
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.16)) {
                            scroller.scrollTo("terminal.contents", anchor: .bottomLeading)
                        }
                    } label: {
                        Image(systemName: "chevron.down").font(.footnote.bold())
                            .foregroundStyle(Color.terminalInk).frame(width: 32, height: 32)
                            .background(Color(white: 0.25), in: Circle()).toolTarget()
                    }
                    .padding(.trailing, 14)
                    .accessibilityLabel("Return to latest output")
                    .accessibilityIdentifier("terminal.follow")
                }
            }
    }

    private var handle: some View {
        let fraction = min(1, max(0, -bounds.minY / max(1, bounds.height - height)))
        let thumb = min(height, max(23, height * height / max(1, bounds.height)))
        let travel = max(1, height - thumb)
        return Capsule().fill(Color.terminalInk.opacity(reading ? 0.76 : 0.45))
            .frame(width: reading ? 4 : 3, height: thumb)
            .offset(y: travel * fraction)
            .padding(.trailing, 3)
            .frame(width: 18, height: height, alignment: .topTrailing)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 2, coordinateSpace: .global)
                .onChanged { drag in
                    if dragOrigin == nil { dragOrigin = fraction }
                    let target = min(1, max(0, (dragOrigin ?? fraction) + drag.translation.height / travel))
                    reading = target < 1
                    scroller.scrollTo("terminal.contents", anchor: UnitPoint(x: 0, y: target))
                }.onEnded { _ in
                    dragOrigin = nil
                    reading = bounds.maxY > height + 2
                })
            .accessibilityHidden(true)
    }
}
