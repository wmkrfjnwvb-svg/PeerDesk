import SwiftUI

/// Use the same touch gesture and edge affordance in the assistant and shell.
/// The shell reserves space for its page button. In the assistant, the
/// half-visible last item and thin progress strip invite a direct swipe.
struct ControlStrip<Content: View>: View {
    var vertical = false
    var spacing: CGFloat = 0
    var belt = false
    @ViewBuilder let content: () -> Content
    @Namespace private var space
    @State private var track = CGRect.zero
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion
    @AppStorage("reduceMotion") private var reduceMotion = false

    private struct Track: PreferenceKey {
        static var defaultValue: CGRect { .zero }
        static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = nextValue() }
    }

    /// Keep navigation controls at the two ends stationary. The arrow
    /// fades reveal clipped buttons without covering their hit targets.
    private func indicator(length: CGFloat) -> some View {
        let extent = max(1, vertical ? track.height : track.width)
        let offset = max(0, vertical ? -track.minY : -track.minX)
        let progress = min(1, offset / max(1, extent - length))
        let rail = max(0, length * 0.86)
        let thumb = rail * min(1, length / extent)
        return ZStack {
            if offset > 1 { hint(back: true) }
            if offset + length + 1 < extent { hint(back: false) }
            Capsule().fill(Color.peerEdge)
                .frame(width: vertical ? 2.5 : rail, height: vertical ? rail : 2.5)
                .overlay(alignment: .topLeading) {
                    Capsule().fill(Color.peerMuted.opacity(0.75))
                        .frame(width: vertical ? 2.5 : thumb, height: vertical ? thumb : 2.5)
                        .offset(x: vertical ? 0 : progress * (rail - thumb),
                                y: vertical ? progress * (rail - thumb) : 0)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: vertical ? .trailing : .bottom)
        }
    }

    private func hint(back: Bool) -> some View {
        let near: UnitPoint = vertical ? .top : .leading
        let far: UnitPoint = vertical ? .bottom : .trailing
        let edge: Alignment = vertical ? (back ? .top : .bottom) : (back ? .leading : .trailing)
        return LinearGradient(colors: [Color.peerSurface, Color.peerSurface.opacity(0)],
                              startPoint: back ? near : far, endPoint: back ? far : near)
            .frame(width: vertical ? nil : 22, height: vertical ? 22 : nil)
            .overlay(alignment: edge) {
                Image(systemName: vertical ? (back ? "chevron.up" : "chevron.down") :
                        (back ? "chevron.left" : "chevron.right"))
                    .font(.caption2.weight(.semibold)).foregroundStyle(Color.peerMuted)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: edge)
    }

    var body: some View {
        GeometryReader { area in
            let axis: Axis.Set = vertical ? .vertical : .horizontal
            let items = vertical ? AnyLayout(VStackLayout(spacing: spacing)) : AnyLayout(HStackLayout(spacing: spacing))
            let row = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
            let length = vertical ? area.size.height : area.size.width
            let clipped = (vertical ? track.height : track.width) > length + 1
            let atEnd = (vertical ? track.maxY : track.maxX) <= length - 41
            ScrollViewReader { scroll in
                row {
                    ScrollView(axis, showsIndicators: false) {
                        items {
                            Color.clear.frame(width: 0.25, height: 0.25).id("start")
                            content()
                            Color.clear.frame(width: 0.25, height: 0.25).id("finish")
                        }
                        .background {
                            GeometryReader { geometry in
                                Color.clear.preference(key: Track.self, value: geometry.frame(in: .named(space)))
                            }
                        }
                    }
                    .coordinateSpace(name: space)
                    .onPreferenceChange(Track.self) { track = $0 }
                    .scrollBounceBehavior(.basedOnSize, axes: axis)
                    .accessibilityIdentifier(belt ? "assistant.strip" : "shortcut.strip")
                    .overlay {
                        if belt && clipped {
                            indicator(length: length)
                                .allowsHitTesting(false)
                                .accessibilityHidden(true)
                        }
                    }
                    if !belt && clipped {
                        Button {
                            withAnimation((reduceMotion || systemReduceMotion) ? nil : .easeOut(duration: 0.16)) {
                                scroll.scrollTo(atEnd ? "start" : "finish",
                                                anchor: vertical ? (atEnd ? .top : .bottom) : (atEnd ? .leading : .trailing))
                            }
                        } label: {
                            Image(systemName: vertical ? (atEnd ? "chevron.up" : "chevron.down") :
                                    (atEnd ? "chevron.left" : "chevron.right"))
                                .font(.footnote.weight(.semibold))
                                .foregroundStyle(Color.peerAction)
                                .frame(width: 44, height: 44)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(atEnd ? Text("Previous controls") : Text("More controls"))
                    }
                }
                .frame(width: area.size.width, height: area.size.height)
            }
        }
    }
}
