import AVFoundation
import SwiftUI
import UIKit

struct DesktopCanvas: UIViewRepresentable {
    @ObservedObject var session: Session
    let video: PDVideo
    let keyboardActive: Bool

    func makeUIView(context: Context) -> DesktopView {
        DesktopView(session: session, video: video)
    }

    func updateUIView(_ view: DesktopView, context: Context) {
        view.updateInput(session.controls.inputID, keyboardActive: keyboardActive)
    }

    static func dismantleUIView(_ view: DesktopView, coordinator: ()) {
        view.invalidate()
    }
}

final class DesktopView: UIView, UIKeyInput {
    private weak var session: Session?
    private let video: PDVideo
    private var stream: PDStream?
    private var geometry = DesktopGeometry()
    private var inputID: UUID
    private var touchIDs = [ObjectIdentifier: UInt32]()
    private var nextID: UInt32 = 0
    private var ticker: CADisplayLink?

    init(session: Session, video: PDVideo) {
        self.session = session
        inputID = session.controls.inputID
        self.video = video
        super.init(frame: .zero)
        clipsToBounds = true
        isMultipleTouchEnabled = true
        backgroundColor = .black
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFramesPerSecond = 30
        link.add(to: .main, forMode: .common)
        ticker = link
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    func updateInput(_ id: UUID, keyboardActive: Bool) {
        if inputID != id {
            touchIDs.removeAll()
            if isFirstResponder { resignFirstResponder() }
            inputID = id
            refresh()
        }
        if keyboardActive && !isFirstResponder { becomeFirstResponder() }
        if !keyboardActive && isFirstResponder { resignFirstResponder() }
    }

    func invalidate() {
        ticker?.invalidate()
        ticker = nil
        stream?.layer.removeFromSuperlayer()
        stream = nil
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        refresh()
    }

    @objc private func tick() {
        refresh()
        // 首个关键帧可能早于认证事件。仅在等待期间检查渲染器当前的图像，不读取像素内容。
        if let stream, let session, session.controls.phase == .waitingForFrame,
           window != nil, !geometry.rect.isEmpty, stream.layer.superlayer === layer {
            let renderer = stream.layer.sampleBufferRenderer
            if renderer.status == .rendering, renderer.displayedPixelBuffer() != nil {
                session.activateFrame(stream.generation)
            }
        }
        if !touchIDs.isEmpty && session?.controls.access == .control {
            forward(0, [], ProcessInfo.processInfo.systemUptime)
        }
    }

    private func refresh() {
        guard let next = video.stream, next.generation == session?.controls.generation else {
            stream?.layer.removeFromSuperlayer()
            stream = nil
            return
        }
        let changed = stream !== next
        if changed {
            stream?.layer.removeFromSuperlayer()
            stream = next
            if session?.controls.switching == true { geometry = DesktopGeometry() }
            layer.addSublayer(next.layer)
        }
        let before = geometry.rect
        geometry.resize(canvas: bounds.size, video: next.pictureSize)
        if changed || geometry.rect != before { placeVideo() }
    }

    private func placeVideo() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        stream?.layer.frame = geometry.rect
        CATransaction.commit()
        session?.setView(geometry.rect, scale: traitCollection.displayScale)
    }

    private func forward(_ phase: Int32, _ points: [PDFinger], _ time: TimeInterval) {
        guard let session else { return }
        let before = geometry.rect
        for change in session.touch(phase, points, time: time, from: inputID) {
            switch change.type {
            case "zoom":
                geometry.zoom(change.factor ?? 1, around: CGPoint(x: change.cx ?? 0, y: change.cy ?? 0))
            case "pan":
                geometry.pan(change.dx ?? 0, change.dy ?? 0)
            case "haptic" where session.controls.access == .control:
                UIImpactFeedbackGenerator(style: .light).impactOccurred()
            default: break
            }
        }
        if before != geometry.rect { placeVideo() }
    }

    private func sendTouches(_ touches: Set<UITouch>, phase: Int32) {
        guard !geometry.rect.isEmpty, let time = touches.map(\.timestamp).max() else { return }
        let points = touches.compactMap { touch -> PDFinger? in
            let key = ObjectIdentifier(touch)
            if phase == 0 {
                nextID &+= 1
                touchIDs[key] = nextID
            }
            guard let id = touchIDs[key] else { return nil }
            if phase >= 2 { touchIDs.removeValue(forKey: key) }
            let point = touch.location(in: self)
            return PDFinger(id: id, x: Float(point.x), y: Float(point.y))
        }
        if !points.isEmpty { forward(phase, points, time) }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 0) }
    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 1) }
    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 2) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 3) }

    override var canBecomeFirstResponder: Bool { session?.controls.acceptsKey(from: inputID) == true }
    var hasText: Bool { true }
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    func insertText(_ text: String) {
        if isFirstResponder { session?.type(text, from: inputID) }
    }
    func deleteBackward() {
        if isFirstResponder { session?.press(0x2A, from: inputID) }
    }
}
