import SwiftUI

struct RemoteScreen: View {
    @ObservedObject var session: Session
    let video: PDVideo
    @State private var collapsed = false
    @State private var confirm = false

    var body: some View {
        ZStack(alignment: .topTrailing) {
            VStack(spacing: 0) {
                if !collapsed { toolbar }
                ZStack {
                    DesktopCanvas(session: session, video: video)
                    if !session.connected {
                        Color.black
                        ProgressView(session.metrics).tint(.white)
                    }
                }
                if session.typing { shortcuts }
            }
            if collapsed {
                Button { collapsed = false } label: {
                    Image(systemName: "chevron.down").frame(width: 44, height: 44)
                        .background(.ultraThinMaterial, in: Circle())
                }
                .padding(8)
                .accessibilityLabel("Show toolbar")
            }
        }
        .preferredColorScheme(.dark)
        .background(Color.black.ignoresSafeArea())
        .foregroundStyle(.white)
        .statusBarHidden()
        .confirmationDialog("Disconnect?", isPresented: $confirm) {
            Button("Disconnect", role: .destructive) { session.stop() }
            Button("Cancel", role: .cancel) {}
        }
    }

    private var toolbar: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 4) {
                Text(verbatim: session.name).font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 4)
                Button { session.typing.toggle() } label: {
                    Image(systemName: "keyboard").frame(width: 44, height: 44)
                        .background(session.typing ? Color.blue : Color.clear, in: RoundedRectangle(cornerRadius: 10))
                }
                .disabled(!session.connected)
                .accessibilityLabel("Keyboard")
                Button { collapsed = true } label: {
                    Image(systemName: "chevron.up").frame(width: 44, height: 44)
                }
                .accessibilityLabel("Hide toolbar")
                Button("Disconnect") { confirm = true }
                    .foregroundStyle(.pink).buttonStyle(.bordered).tint(.red)
            }
            HStack {
                Circle().fill(session.connected ? Color.mint : Color.orange).frame(width: 7, height: 7)
                Text(verbatim: session.metrics).font(.caption.monospacedDigit())
            }
            if !session.notice.isEmpty {
                Text(verbatim: session.notice).font(.footnote).foregroundStyle(.yellow)
            }
        }
        .padding(.horizontal, 14).padding(.bottom, 10)
        .background(Color(red: 0.07, green: 0.12, blue: 0.19))
    }

    private var shortcuts: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack {
                ForEach(Array(["Esc", "Tab", "←", "↑", "↓", "→", "⌫"].enumerated()), id: \.offset) { index, title in
                    Button(title) { session.press([0x29, 0x2B, 0x50, 0x52, 0x51, 0x4F, 0x2A][index]) }
                        .frame(minWidth: 42, minHeight: 44)
                }
                Button { session.typing = false } label: {
                    Image(systemName: "keyboard.chevron.compact.down").frame(width: 44, height: 44)
                }
                .accessibilityLabel("Hide keyboard")
            }.padding(.horizontal, 8)
        }.background(.ultraThinMaterial)
    }
}
