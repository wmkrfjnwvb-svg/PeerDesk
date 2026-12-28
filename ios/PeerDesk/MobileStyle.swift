import SwiftUI
import UIKit

/// Cloud White colors, resolved against the
/// presentation's traits so sheets and the in-app appearance setting agree.
extension Color {
    private static func peer(light: UInt32, dark: UInt32) -> Color {
        Color(uiColor: UIColor { traits in
            let value = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(value >> 16) / 255, green: CGFloat((value >> 8) & 255) / 255,
                           blue: CGFloat(value & 255) / 255, alpha: 1)
        })
    }

    static let peerPage = peer(light: 0xFFFFFF, dark: 0x17191E)
    static let peerField = peer(light: 0xFFFFFF, dark: 0x242831)
    static let peerFieldStroke = peer(light: 0x838E9F, dark: 0x758399)
    static let peerBackground = peer(light: 0xFFFFFF, dark: 0x17191E)
    static let peerSurface = peer(light: 0xFFFFFF, dark: 0x1E2128)
    static let peerInset = peer(light: 0xF5F7FA, dark: 0x242831)
    static let peerMuted = peer(light: 0x5E6A7C, dark: 0xBFC6D5)
    static let peerAction = peer(light: 0x2559DF, dark: 0x99B4FF)
    static let peerSoft = peer(light: 0xEAF0FF, dark: 0x27365C)
    static let peerPrimary = peer(light: 0x2559DF, dark: 0x8CAAFF)
    static let peerOnPrimary = peer(light: 0xFFFFFF, dark: 0x101D39)
    static let peerSuccess = peer(light: 0x187241, dark: 0x68CD89)
    static let peerDanger = peer(light: 0xBB3038, dark: 0xFF9595)
    static let peerWarning = peer(light: 0x8C550A, dark: 0xF8B752)
    static let terminalBackground = peer(light: 0x14171E, dark: 0x14171E)
    static let terminalInk = peer(light: 0xE8EDF6, dark: 0xE8EDF6)
    static let terminalCursor = peer(light: 0xE8EDF6, dark: 0xE8EDF6)
    static let peerInk = peer(light: 0x181B23, dark: 0xF6F7FA)
    static let peerEdge = peer(light: 0xE5E8EE, dark: 0x303540)
    static let peerLine = peer(light: 0xD8DCE3, dark: 0x404654)
    static let peerNav = peer(light: 0xF6F7F9, dark: 0x111319)
    static let peerMedia = peer(light: 0x7747B8, dark: 0xBDA7F7)
}

/// SwiftUI sheets are presented above the app's root overlay. Apply the
/// same cover to each sheet that can contain device, path or account data.
struct PrivacyCover: ViewModifier {
    @Environment(\.scenePhase) private var scene

    func body(content: Content) -> some View {
        content.accessibilityHidden(scene != .active)
            .overlay {
                if scene != .active {
                    Color.peerBackground.ignoresSafeArea().overlay { Brand() }
                }
            }
    }
}

// Keep the system navigation appearance in dark mode.
struct MainPageBackground: ViewModifier {
    var enabled = true
    @Environment(\.colorScheme) private var scheme

    func body(content: Content) -> some View {
        if enabled && scheme == .light {
            content.background(Color.peerPage)
                .toolbarBackground(Color.white, for: .navigationBar)
                .toolbarBackground(.visible, for: .navigationBar)
        } else {
            content
        }
    }
}

struct PeerActionStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    var subtle = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.subheadline.weight(.medium))
            .padding(.horizontal, 12).padding(.vertical, 5)
            .frame(minWidth: 40, minHeight: 36)
            .foregroundStyle(subtle ? Color.peerAction : Color.peerOnPrimary)
            .background(subtle ? Color.peerSoft : Color.peerPrimary, in: RoundedRectangle(cornerRadius: 9))
            .frame(minWidth: 44, minHeight: 44)
            .opacity(!enabled ? 0.48 : configuration.isPressed ? 0.78 : 1)
            .contentShape(Rectangle())
    }
}

/// Preserve the same geometry while adding a shape cue for users who
/// request higher contrast or differentiation without color.
struct SelectionOutline: ViewModifier {
    let selected: Bool
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiate
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        content.overlay {
            if selected && (differentiate || contrast == .increased) {
                RoundedRectangle(cornerRadius: 8).strokeBorder(Color.peerAction, lineWidth: 2)
                    .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
}

extension View {
    func toolTarget() -> some View {
        frame(width: 44, height: 44).contentShape(Rectangle())
    }

    func inputSurface(focused: Bool, warning: Bool = false, inset: Bool = false) -> some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        let edge = warning ? Color.peerWarning : focused ? Color.peerAction : inset ? Color.peerEdge : Color.peerLine
        return background(inset ? Color.peerInset : Color.peerField, in: shape)
            .overlay(shape.strokeBorder(edge, lineWidth: warning || focused ? 2 : 1).allowsHitTesting(false))
    }

    func fieldStyle(_ focused: Bool) -> some View {
        padding(.horizontal, 12).frame(minHeight: 48).inputSurface(focused: focused)
    }

    func card() -> some View {
        padding(.vertical, 12)
            .overlay(alignment: .top) { Divider().allowsHitTesting(false) }
    }
}

extension Image {
    /// Icons grow with the system text size, with enough inset left for
    /// the smallest 44-point touch target. Text labels remain unbounded.
    func toolGlyph(_ weight: Font.Weight = .medium) -> some View {
        font(.body.weight(weight)).dynamicTypeSize(...DynamicTypeSize.xxxLarge)
    }
}

/// Shared small-screen label for the home and in-session sidebars.
struct RailCaption: View {
    let icon: String
    let title: LocalizedStringKey
    let active: Bool

    var body: some View {
        VStack(spacing: 4) {
            Image(systemName: icon).toolGlyph(active ? .semibold : .regular)
            Text(title).font(.caption2.weight(active ? .semibold : .medium))
                .lineLimit(1).minimumScaleFactor(0.82)
        }
        .frame(maxWidth: .infinity, minHeight: 52)
        .contentShape(Rectangle())
    }
}

/// The images are application assets, never previews of a user's remote screen.
struct DeviceArtwork: View {
    let peer: RecentDevice?

    private var asset: String? {
        guard let peer else { return nil }
        switch peer.os {
        case "macOS": return peer.name.localizedCaseInsensitiveContains("book") ? "DeskLaptop" : "DeskStudio"
        case "Windows": return "DeskMonitor"
        case "Linux": return "DeskServer"
        default: return nil
        }
    }

    var body: some View {
        Group {
            if let asset {
                Image(asset).resizable().scaledToFit()
            } else {
                Image(systemName: peer?.os == "Android" ? "smartphone" : "desktopcomputer")
                    .font(.title2).foregroundStyle(Color.peerMuted)
            }
        }
        .frame(width: 50, height: 42)
        .accessibilityHidden(true)
    }
}

struct EmptyDevicesArtwork: View {
    var body: some View {
        ZStack(alignment: .bottomTrailing) {
            Image("DeskMonitor").resizable().scaledToFit()
                .frame(width: 106, height: 85).padding(.trailing, 32).padding(.bottom, 6)
            Image("DeskLaptop").resizable().scaledToFit().frame(width: 82, height: 66)
        }
        .accessibilityHidden(true)
    }
}

/// Keep the same three actions in the same order on the connection form,
/// recent devices and the address book. No hidden horizontal scrolling.
struct ConnectionActions: View {
    let prefix: String
    var selection: DeviceAction? = nil
    var destination = ""
    let choose: (DeviceAction) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass

    var body: some View {
        let stacked = typeSize >= .xxLarge
        let axis = stacked ? AnyLayout(VStackLayout(spacing: 4)) : AnyLayout(HStackLayout(spacing: 4))
        axis {
            ForEach(DeviceAction.allCases) { action in
                let active = selection == action
                let emphasized = active || (selection == nil && action == .desktop)
                let short: LocalizedStringKey = selection == nil && action == .desktop ? "Connect" : action.title
                Button { choose(action) } label: {
                    Group {
                        if stacked {
                            Label(action.title, systemImage: action.icon)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, 10)
                        } else {
                            HStack(spacing: 5) {
                                if typeSize <= .large { Image(systemName: action.icon).font(.footnote) }
                                Text(short).multilineTextAlignment(.center).lineLimit(2).minimumScaleFactor(0.86)
                            }
                        }
                    }
                    .font(.subheadline.weight(emphasized ? .semibold : .medium))
                    .foregroundStyle(emphasized ? Color.peerAction : selection == nil ? Color.peerInk : Color.peerMuted)
                    .frame(maxWidth: .infinity, minHeight: 44, maxHeight: .infinity)
                    .background {
                        if stacked && active {
                            RoundedRectangle(cornerRadius: 10).fill(Color.peerSoft)
                        }
                    }
                    .overlay(alignment: .bottom) {
                        if active && !stacked {
                            Capsule().fill(Color.peerAction).frame(height: 3).padding(.horizontal, 10)
                        }
                    }
                    .overlay(alignment: .leading) {
                        if !stacked && selection == nil && action != .desktop {
                            Rectangle().fill(Color.peerEdge).frame(width: 1, height: 16)
                        }
                    }
                    .modifier(SelectionOutline(selected: active))
                    .contentShape(Rectangle())
                }
                .accessibilityLabel(Text(stacked ? action.title : short))
                .accessibilityValue(Text(verbatim: destination))
                .accessibilityIdentifier(prefix + action.rawValue)
                .accessibilityAddTraits(active ? .isSelected : [])
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .background(selection == nil ? Color.peerInset : Color.clear, in: RoundedRectangle(cornerRadius: 11))
    }
}

/// On compact screens the identity and menu stay together above the actions.
struct DeviceRow<Identity: View, Options: View>: View {
    let inline: Bool
    let prefix: String
    let destination: String
    let choose: (DeviceAction) -> Void
    @ViewBuilder let identity: () -> Identity
    @ViewBuilder let options: () -> Options

    var body: some View {
        VStack(spacing: 4) {
            HStack(spacing: 6) {
                identity().frame(maxWidth: .infinity, alignment: .leading)
                if inline { actions.frame(width: 296) }
                options().accessibilityValue(Text(verbatim: destination))
            }
            if !inline { actions }
        }
        .padding(.vertical, inline ? 14 : 8)
    }

    private var actions: some View {
        ConnectionActions(prefix: prefix, destination: destination, choose: choose)
    }
}

func shortcutName(_ key: String) -> Text {
    switch key {
    case "↑": return Text("Up arrow")
    case "↓": return Text("Down arrow")
    case "←": return Text("Left arrow")
    case "→": return Text("Right arrow")
    case "⌫": return Text("Backspace")
    default: return Text(verbatim: key)
    }
}

struct TouchGuide: View {
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            row("Click", "Tap with one finger.")
            row("Right-click", "Tap with two fingers or hold and release.")
            row("Drag", "Hold and move.")
            row("Pan", "Swipe with one finger.")
            row("Scroll", "Swipe with two fingers.")
            row("Zoom", "Pinch in or out.")
        }
    }

    private func row(_ action: LocalizedStringKey, _ gesture: LocalizedStringKey) -> some View {
        let stacked = typeSize >= .xxLarge
        let axis = stacked ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                           : AnyLayout(HStackLayout(alignment: .top, spacing: 12))
        return axis {
            Text(action).font(.subheadline.weight(.medium))
                .frame(width: stacked ? nil : 84, alignment: .leading)
            Text(gesture).font(.subheadline).foregroundStyle(Color.peerMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}
