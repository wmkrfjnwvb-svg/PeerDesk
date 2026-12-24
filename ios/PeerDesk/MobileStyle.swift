import SwiftUI
import UIKit

/// Desktop colors from the project design guide, resolved against the
/// presentation's traits so sheets and the in-app appearance setting agree.
extension Color {
    private static func peer(light: UInt32, dark: UInt32) -> Color {
        Color(uiColor: UIColor { traits in
            let value = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(value >> 16) / 255, green: CGFloat((value >> 8) & 255) / 255,
                           blue: CGFloat(value & 255) / 255, alpha: 1)
        })
    }

    static let peerPage = peer(light: 0xEDF1F6, dark: 0x111318)
    static let peerField = peer(light: 0xFFFFFF, dark: 0x20242B)
    static let peerBackground = peer(light: 0xFFFFFF, dark: 0x111318)
    static let peerSurface = peer(light: 0xFFFFFF, dark: 0x1A1D23)
    static let peerInset = peer(light: 0xF6F8FA, dark: 0x20242B)
    static let peerMuted = peer(light: 0x536279, dark: 0xA9B0BB)
    static let peerAction = peer(light: 0x195BC7, dark: 0x8CC0FF)
    static let peerSoft = peer(light: 0xE8F1FF, dark: 0x13294A)
    static let peerBlue = peer(light: 0x195BC7, dark: 0x4D9BFF)
    static let peerOnBlue = peer(light: 0xFFFFFF, dark: 0x111318)
    static let peerSuccess = peer(light: 0x047857, dark: 0x34D399)
    static let peerWarning = peer(light: 0x854D0E, dark: 0xFACC6B)
    static let terminalBackground = peer(light: 0x142031, dark: 0x101A28)
    static let terminalInk = peer(light: 0xE6EDF7, dark: 0xE6EDF7)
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
            .padding(.horizontal, 12).padding(.vertical, 6)
            .frame(minWidth: 44, minHeight: 46)
            .foregroundStyle(subtle ? Color.peerAction : Color.peerOnBlue)
            .background(subtle ? Color.peerSoft : Color.peerBlue, in: RoundedRectangle(cornerRadius: 10))
            .opacity(!enabled ? 0.48 : configuration.isPressed ? 0.78 : 1)
            .contentShape(Rectangle())
    }
}

/// The primary action retains its full text. When the labels outgrow a row
/// (small phone / larger Dynamic Type), put the two tools on the next line.
struct ConnectionActions: View {
    let primary: DeviceAction
    let home: Bool
    let choose: (DeviceAction) -> Void

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                mainButton
                tools(expanded: false)
            }
            VStack(spacing: 8) {
                mainButton
                tools(expanded: true)
            }
        }
    }

    private var mainButton: some View {
        Button { choose(primary) } label: {
            Text(primary.title)
                .font(.body.weight(.semibold)).multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(PeerActionStyle(subtle: !home))
        .accessibilityIdentifier(home ? "connect" : "device.inline.desktop")
    }

    private func tools(expanded: Bool) -> some View {
        HStack(spacing: 8) {
            ForEach(DeviceAction.allCases.filter { $0 != primary }) { action in
                Button { choose(action) } label: {
                    HStack(spacing: 6) {
                        Image(systemName: action.icon).font(.body.weight(.medium))
                        if expanded { Text(action.title).font(.subheadline.weight(.medium)) }
                    }
                    .frame(minWidth: 46, maxWidth: expanded ? .infinity : nil, minHeight: 46)
                    .padding(.horizontal, expanded ? 4 : 0)
                    .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.peerMuted.opacity(0.24)))
                }
                .accessibilityLabel(Text(action.title))
                .accessibilityIdentifier((home ? "home." : "device.inline.") + action.rawValue)
            }
        }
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
