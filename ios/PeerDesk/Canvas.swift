import SwiftUI
import UIKit

/// A menu tap is a one-shot change, not a persistent zoom setting. Applying
/// the same UIView update twice must not magnify the picture twice.
struct DesktopZoomRequest: Equatable {
    let change: DesktopGeometry.ZoomChange
    let id = UUID()
}

struct DesktopCanvas: UIViewRepresentable {
    @ObservedObject var session: Session
    let video: PDVideo
    let overlay: CGRect
    let inputEnabled: Bool
    let zoomRequest: DesktopZoomRequest?
    let pictureChanged: (CGSize, DesktopGeometry.ZoomRange) -> Void

    func makeUIView(context: Context) -> DesktopView {
        DesktopView(session: session, video: video)
    }

    func updateUIView(_ view: DesktopView, context: Context) {
        view.overlay = overlay
        view.pictureChanged = pictureChanged
        view.updateZoom(zoomRequest)
        view.updateInput(session.controls.inputID, enabled: inputEnabled, keyboardActive: session.controls.typing)
    }

    static func dismantleUIView(_ view: DesktopView, coordinator: ()) {
        view.invalidate()
    }
}

final class DesktopView: UIView, UIKeyInput {
    private weak var session: Session?
    private let video: PDVideo
    private var geometry = DesktopGeometry()
    private var inputID: UUID
    var overlay: CGRect = .zero {
        didSet { if overlay != oldValue { cancelGesture() } }
    }
    private var gesture = DesktopTouches<ObjectIdentifier>()
    private var touchIDs = [ObjectIdentifier: UInt32]()
    private var nextID: UInt32 = 0
    private var ticker: CADisplayLink?
    private var lastPicture: CGSize = .zero
    private var lastRange: DesktopGeometry.ZoomRange = .minimum
    private var lastZoomRequest: DesktopZoomRequest?
    var pictureChanged: ((CGSize, DesktopGeometry.ZoomRange) -> Void)?

    init(session: Session, video: PDVideo) {
        self.session = session
        inputID = session.controls.inputID
        self.video = video
        super.init(frame: .zero)
        clipsToBounds = true
        isMultipleTouchEnabled = true
        backgroundColor = .black
        layer.addSublayer(video.layer)
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFramesPerSecond = 30
        link.add(to: .main, forMode: .common)
        ticker = link
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    func updateZoom(_ request: DesktopZoomRequest?) {
        guard let request, request != lastZoomRequest else { return }
        lastZoomRequest = request
        guard !geometry.rect.isEmpty else { return }
        cancelGesture()
        geometry.apply(request.change)
        placeVideo()
    }

    func updateInput(_ id: UUID, enabled: Bool, keyboardActive: Bool) {
        if !enabled { cancelGesture() }
        isUserInteractionEnabled = enabled
        if inputID != id {
            gesture = DesktopTouches()
            touchIDs.removeAll()
            if isFirstResponder { resignFirstResponder() }
            inputID = id
        }
        if enabled && keyboardActive && !isFirstResponder { becomeFirstResponder() }
        if (!enabled || !keyboardActive) && isFirstResponder { resignFirstResponder() }
    }

    func invalidate() {
        cancelGesture()
        ticker?.invalidate()
        ticker = nil
        pictureChanged = nil
        video.layer.removeFromSuperlayer()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        refresh()
    }

    @objc private func tick() {
        refresh()
        let picture = video.pictureSize
        if picture != lastPicture || geometry.zoomRange != lastRange {
            lastPicture = picture
            lastRange = geometry.zoomRange
            pictureChanged?(picture, lastRange)
        }
        if gesture.active && session?.controls.access == .control {
            forward(0, [], ProcessInfo.processInfo.systemUptime)
        }
    }

    private func refresh() {
        let size = video.pictureSize
        if size == .zero { cancelGesture(); return }
        let before = geometry.rect
        geometry.resize(canvas: bounds.size, video: size)
        if geometry.rect != before {
            cancelGesture()
            placeVideo()
        }
    }

    private func placeVideo() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        video.layer.frame = geometry.rect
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

    private func cancelGesture() {
        if gesture.cancel() == .cancel { releaseGesture() }
    }

    private func releaseGesture() {
        // A zero-count pd_touch is a timer tick. Cancel requires one finite
        // point and resets the entire recognizer, releasing a held mouse button.
        guard let id = touchIDs.values.first else { return }
        touchIDs.removeAll()
        forward(3, [PDFinger(id: id, x: 0, y: 0)], ProcessInfo.processInfo.systemUptime)
    }

    private func sendTouches(_ touches: Set<UITouch>, phase: Int32) {
        guard isUserInteractionEnabled, let time = touches.map(\.timestamp).max() else { return }
        let samples = touches.map { (ObjectIdentifier($0), $0.location(in: self)) }
        let inside = samples.allSatisfy { geometry.accepts($0.1, excluding: overlay) }
        switch gesture.route(samples.map({ $0.0 }), phase: phase, inside: inside) {
        case .ignore: return
        case .cancel:
            releaseGesture()
            return
        case .send: break
        }
        let points = samples.compactMap { key, point -> PDFinger? in
            if phase == 0 {
                nextID &+= 1
                touchIDs[key] = nextID
            }
            guard let id = touchIDs[key] else { return nil }
            if phase == 2 { touchIDs.removeValue(forKey: key) }
            return PDFinger(id: id, x: Float(point.x), y: Float(point.y))
        }
        if !points.isEmpty { forward(phase, points, time) }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 0) }
    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 1) }
    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 2) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { sendTouches(touches, phase: 3) }

    override var canBecomeFirstResponder: Bool { isUserInteractionEnabled && session?.controls.acceptsKey(from: inputID) == true }
    var hasText: Bool { true }
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    func insertText(_ text: String) {
        if isUserInteractionEnabled && isFirstResponder { session?.type(text, from: inputID) }
    }
    func deleteBackward() {
        if isUserInteractionEnabled && isFirstResponder { session?.press(0x2A, from: inputID) }
    }
}
