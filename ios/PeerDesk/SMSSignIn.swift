import SwiftUI
import UIKit

struct SMSSignIn: View {
    @EnvironmentObject private var account: Account
    @Environment(\.verticalSizeClass) private var height
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var active: Bool
    @State private var phone = ""
    @State private var code = ""
    @State private var prompt: SMSPrompt?
    @State private var picture: UIImage?
    @State private var remaining = 0
    @State private var waiting = false
    @State private var error: String?
    @FocusState private var focus: Field?

    private enum Field { case phone, image, sms }
    private var field: Field {
        if prompt?.image != nil { return .image }
        return prompt == nil ? .phone : .sms
    }
    private var ready: Bool {
        switch field {
        case .phone: return SMSChallenge.validPhone(phone)
        case .image: return picture != nil && remaining > 0 && VerificationImage.valid(code)
        case .sms: return SMSChallenge.validCode(code)
        }
    }
    private var warning: String? {
        if let error { return error }
        if let image = prompt?.image {
            if picture == nil { return String(localized: "Image unavailable. Request a new one.") }
            if remaining == 0 { return String(localized: "Image expired. Request a new one.") }
            if image.incorrect && code.isEmpty { return String(localized: "Code incorrect or expired. Try the new image.") }
        }
        if field == .phone && phone.count == 11 && !ready {
            return String(localized: "Enter an 11-digit mainland China mobile number.")
        }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            let title: LocalizedStringKey = field == .sms ? "SMS code sent" : "Sign in with SMS"
            Text(title)
                .font(.headline).accessibilityAddTraits(.isHeader)
            if let prompt {
                let masked = "+86 \(prompt.phone.prefix(3)) •••• \(prompt.phone.suffix(4))"
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 8))
                layout {
                    Text(verbatim: masked)
                        .font(.subheadline).foregroundStyle(Color.peerMuted).privacySensitive()
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Change number", action: changeNumber)
                        .font(.subheadline).frame(minHeight: 44).layoutPriority(1)
                }
                if prompt.image != nil { verificationHint(prompt) }
            }
            let compact = height == .compact && typeSize < .xxLarge
            let form = compact ? AnyLayout(HStackLayout(spacing: 12))
                : AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            form {
                if field == .image {
                    verificationImage.frame(maxWidth: compact ? 160 : 190, maxHeight: 64)
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                }
                input.padding(.horizontal, 12).frame(minHeight: 48)
                    .inputSurface(focused: focus == field, warning: warning != nil)
                Button(action: submit) {
                    HStack(spacing: 8) {
                        if waiting || account.busy { ProgressView().controlSize(.small) }
                        Text(compact && field == .image ? LocalizedStringKey("Send SMS") : action)
                            .font(.body.weight(.semibold))
                    }.frame(maxWidth: compact ? nil : .infinity)
                }
                .buttonStyle(PeerActionStyle()).disabled(!ready)
                .accessibilityLabel(Text(action))
                .accessibilityIdentifier("account.sms.submit")
                .layoutPriority(1)
            }
            if let warning {
                Text(warning).font(.footnote).foregroundStyle(Color.peerWarning)
                    .accessibilityIdentifier("account.sms.warning")
            }
            if let prompt, prompt.sms != nil {
                if remaining > 0 {
                    Text(String(format: String(localized: "Resend in %lld s"), remaining))
                        .font(.subheadline).monospacedDigit().foregroundStyle(Color.peerMuted)
                } else {
                    Button("Resend") {
                        if let request = try? SMSRequest.send(prompt.phone) { send(request) }
                    }.frame(minHeight: 44)
                }
            }
        }
        .disabled(waiting || account.busy)
        .task(id: prompt?.deadline) {
            guard let prompt else { return }
            while !Task.isCancelled {
                let next = prompt.remaining(Date.timeIntervalSinceReferenceDate)
                remaining = next
                guard next > 0 else { return }
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
            }
        }
        .onChange(of: account.busy) { _, busy in
            if !busy && account.profile == nil && prompt?.sms != nil { focus = .sms }
        }
    }

    @ViewBuilder private var verificationImage: some View {
        if let picture {
            Image(uiImage: picture).resizable().scaledToFit()
                .accessibilityLabel("Verification image")
        } else { Color.peerInset }
    }

    private func verificationHint(_ prompt: SMSPrompt) -> some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 12))
        return layout {
            Text("Enter the letters and numbers shown. Case doesn’t matter.")
                .font(.footnote).foregroundStyle(Color.peerMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button("New image") {
                if let request = try? SMSRequest.refresh(prompt) { send(request) }
            }.font(.subheadline).frame(minHeight: 44).layoutPriority(1)
        }
    }

    private var action: LocalizedStringKey {
        switch field {
        case .phone: return "Send code"
        case .image: return "Verify and send SMS"
        case .sms: return "Sign in"
        }
    }

    @ViewBuilder private var input: some View {
        switch field {
        case .phone:
            TextField("Mobile number (+86)", text: Binding(get: { phone }, set: { new in
                if let number = SMSRequest.normalizedPhone(new) { phone = number; error = nil }
            }))
            .keyboardType(.phonePad).textContentType(.telephoneNumber).privacySensitive()
            .focused($focus, equals: .phone).onSubmit(submit).accessibilityIdentifier("account.phone")
        case .image:
            TextField("5-character code", text: Binding(get: { code }, set: { new in
                let candidate = new.filter { !$0.isWhitespace }
                if candidate.count <= 5 && candidate.allSatisfy({ $0.isASCII && ($0.isNumber || $0.isLetter) }) {
                    code = candidate
                    error = nil
                }
            }))
            .keyboardType(.asciiCapable).textInputAutocapitalization(.never).autocorrectionDisabled()
            .focused($focus, equals: .image).submitLabel(.go).onSubmit(submit)
            .accessibilityIdentifier("account.imageCode")
        case .sms:
            SecureField("6-digit SMS code", text: Binding(get: { code }, set: { new in
                let digits = new.filter { !$0.isWhitespace }
                if digits.utf8.count <= 6 && digits.utf8.allSatisfy({ (48...57).contains($0) }) {
                    code = digits
                    error = nil
                }
            }))
            .textContentType(.oneTimeCode).keyboardType(.numberPad).privacySensitive()
            .focused($focus, equals: .sms).onSubmit(submit).accessibilityIdentifier("account.smsCode")
        }
    }

    private func changeNumber() {
        prompt = nil
        phone = ""
        code = ""
        error = nil
        picture = nil
        active = false
        account.clearSignInMessage()
        focus = .phone
    }

    private func submit() {
        guard ready, !waiting, !account.busy else { return }
        if let prompt, let sms = prompt.sms {
            guard !AppRuntime.offline else { return }
            focus = nil
            account.login(sms, code: code)
            code = ""
        } else if let prompt {
            guard prompt.remaining(Date.timeIntervalSinceReferenceDate) > 0,
                  let request = try? SMSRequest.answer(prompt, code) else { return }
            send(request)
        } else if let request = try? SMSRequest.send(phone) { send(request) }
    }

    private func send(_ request: SMSRequest) {
        guard !waiting, !account.busy else { return }
        waiting = true
        active = true
        error = nil
        focus = nil
        account.clearSignInMessage()
        Task { @MainActor in
            defer { waiting = false; active = prompt != nil }
            do {
                let reply: SMSReply
                if AppRuntime.offline {
                    #if DEBUG && targetEnvironment(simulator)
                    reply = try OfflinePeer.smsReply(request)
                    #else
                    return
                    #endif
                } else {
                    reply = try await AccountAPI.send("auth/sms/send", "POST", body: request.body)
                }
                let now = Date.timeIntervalSinceReferenceDate
                let next = try request.receive(reply, now: now)
                code = ""
                picture = next.image.flatMap { UIImage(data: $0.png) }
                prompt = next
                remaining = next.remaining(now)
                focus = next.sms == nil ? .image : .sms
            } catch AccountError.secureConnection {
                error = AccountError.secureConnectionMessage
            } catch AccountError.tooManyRequests {
                error = String(localized: "Too many requests. Please try again later.")
            } catch {
                error = request.refreshOnly ? String(localized: "Image unavailable. Request a new one.")
                    : String(localized: "Check the number or try again in a minute.")
            }
        }
    }
}
