import SwiftUI
import UIKit

/// 与画布同时挂载，等当前连接的渲染器有图像再退出。动画只表示仍在等待。
struct ConnectionProgress: View {
    let phase: SessionPhase
    let name: String
    let notice: String
    let cancel: () -> Void

    @Environment(\.verticalSizeClass) private var heightClass
    private var compact: Bool { heightClass == .compact }

    private var status: String {
        switch phase {
        case .connecting: String(localized: "Connecting…")
        case .reconnecting: String(localized: "Reconnecting…")
        // 新视频先于连接事件到达时，上一代仍为 ready，但已不匹配视频，暂时遮住画布。
        case .ready: String(localized: "Connecting…")
        case .switching: String(localized: "Switching display…")
        case .verifying: String(localized: "Verifying access…")
        case .waitingForFrame: String(localized: "Waiting for the first frame…")
        }
    }

    var body: some View {
        ZStack {
            RadialGradient(colors: [Color(red: 0.08, green: 0.19, blue: 0.35),
                                    Color(red: 0.045, green: 0.08, blue: 0.15)],
                           center: .center, startRadius: 0, endRadius: 360)
                .ignoresSafeArea()
            GeometryReader { bounds in
                ScrollView {
                    VStack(spacing: compact ? 12 : 24) {
                        ConnectionIndicator()
                            .frame(width: 144, height: 144)
                            .scaleEffect(compact ? 0.72 : 1)
                            .frame(height: compact ? 104 : 144)
                        VStack(spacing: 7) {
                            Text(verbatim: name)
                                .font(.title2.weight(.semibold).monospacedDigit())
                                .lineLimit(1).truncationMode(.middle)
                                .accessibilityAddTraits(.isHeader)
                            Text(verbatim: status)
                                .font(.body).foregroundStyle(.white.opacity(0.88))
                            if case .reconnecting(let attempt) = phase, attempt > 0 {
                                Text("Attempt \(attempt)").font(.footnote.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                            if !notice.isEmpty {
                                Text(verbatim: notice).font(.footnote).foregroundStyle(.orange)
                            }
                        }
                        Button(action: cancel) {
                            Text("Cancel").font(.body.weight(.medium)).frame(minWidth: 96, minHeight: 44)
                        }
                        .buttonStyle(.bordered)
                        .buttonBorderShape(.capsule)
                        .tint(.white)
                    }
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, 24)
                    .padding(.vertical, compact ? 12 : 24)
                    .frame(minHeight: bounds.size.height)
                }
                .scrollBounceBehavior(.basedOnSize)
            }
        }
        .accessibilityAction(.escape) { cancel() }
        .onChange(of: status) { _, message in
            if UIAccessibility.isVoiceOverRunning {
                UIAccessibility.post(notification: .announcement, argument: message)
            }
        }
    }
}

private struct ConnectionIndicator: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let blue = Color(red: 0.18, green: 0.50, blue: 1.0)

    var body: some View {
        ZStack {
            Circle().fill(blue.opacity(0.09))
                .overlay(Circle().stroke(blue.opacity(0.32), lineWidth: 2))
            if !reduceMotion {
                TimelineView(.animation(minimumInterval: 1.0 / 30)) { tick in
                    let turn = tick.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 2) / 2
                    Circle().trim(from: 0, to: 0.3)
                        .stroke(AngularGradient(colors: [blue.opacity(0.04), blue, .cyan],
                                                center: .center, startAngle: .zero, endAngle: .degrees(108)),
                                style: StrokeStyle(lineWidth: 3, lineCap: .round))
                        .rotationEffect(.degrees(turn * 360))
                }
            }
            DevicePair().frame(width: 114, height: 84)
        }
        .accessibilityHidden(true)
    }
}
