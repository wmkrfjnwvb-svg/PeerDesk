import SwiftUI
import UIKit

/// Keep one native editor alive through geometry changes. TextKit lays out
/// around the host's existing prompt on row one and uses full width thereafter.
struct TerminalEditor: UIViewRepresentable {
    @Binding var text: String
    @Binding var focused: Bool
    @Binding var caret: CGRect
    @Binding var composing: Bool
    let font: UIFont
    let lead: CGFloat
    let lineHeight: CGFloat
    let submit: (String?) -> Void
    let preview: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.accessibilityIdentifier = "terminal.input"
        view.accessibilityLabel = String(localized: "Command or input")
        view.isScrollEnabled = false
        view.backgroundColor = .clear
        view.textContainer.lineFragmentPadding = 0
        view.textContainerInset = .zero
        view.textContainer.lineBreakMode = .byCharWrapping
        view.textColor = UIColor(Color.terminalInk)
        view.tintColor = UIColor(Color.terminalCursor)
        view.autocapitalizationType = .none
        view.autocorrectionType = .no
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.smartInsertDeleteType = .no
        view.spellCheckingType = .no
        view.returnKeyType = .default
        view.keyboardAppearance = .dark
        view.delegate = context.coordinator
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.owner = self
        if view.markedTextRange == nil {
            if view.text != text { view.text = text }
            if view.font != font || coordinator.lead != lead {
                coordinator.lead = lead
                view.font = font
                let occupied = CGRect(x: 0, y: 0, width: lead, height: font.lineHeight - 1)
                view.textContainer.exclusionPaths = lead > 0 ? [UIBezierPath(rect: occupied)] : []
            }
        }
        if focused != view.isFirstResponder && view.window != nil {
            if focused { view.becomeFirstResponder() } else { view.resignFirstResponder() }
        }
        coordinator.track(view)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context: Context) -> CGSize? {
        guard let width = proposal.width, width > 0 else { return nil }
        let size = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        return CGSize(width: width, height: max(lineHeight, ceil(size.height)))
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate {
        var owner: TerminalEditor
        var lead: CGFloat?
        init(_ owner: TerminalEditor) { self.owner = owner }

        func textViewDidBeginEditing(_ view: UITextView) {
            if !owner.focused { owner.focused = true }
        }

        func textViewDidEndEditing(_ view: UITextView) {
            if owner.focused { owner.focused = false }
            if owner.composing { owner.composing = false }
        }

        func textViewDidChange(_ view: UITextView) {
            owner.text = view.text
            owner.composing = view.markedTextRange != nil
            view.invalidateIntrinsicContentSize()
            track(view)
        }

        func textViewDidChangeSelection(_ view: UITextView) { track(view) }

        func track(_ view: UITextView) {
            // Measure after SwiftUI has applied a rotation / font change.
            DispatchQueue.main.async { [weak view, weak self] in
                guard let self, let view, view.window != nil, let selection = view.selectedTextRange else { return }
                let rect = view.caretRect(for: selection.end)
                if !rect.isEmpty && rect != owner.caret { owner.caret = rect }
                let marked = view.markedTextRange != nil
                if owner.composing != marked { owner.composing = marked }
            }
        }

        func textView(_ view: UITextView, shouldChangeTextIn range: NSRange, replacementText replacement: String) -> Bool {
            guard view.markedTextRange == nil else { return true }
            if replacement == "\n" || replacement == "\r" || replacement == "\t" {
                guard !owner.composing else { return false }
                owner.submit(replacement == "\t" ? "\t" : nil)
                return false
            }
            if replacement.contains(where: \.isNewline) {
                let line = replacement.split(whereSeparator: \.isNewline).joined(separator: " ")
                owner.preview((view.text as NSString).replacingCharacters(in: range, with: line))
                return false
            }
            return true
        }
    }
}
