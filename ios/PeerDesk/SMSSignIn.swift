import SwiftUI
import UIKit

struct SMSSignIn: View {
    @EnvironmentObject private var account: Account
    @Environment(\.verticalSizeClass) private var height
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.colorScheme) private var scheme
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

    private var caption: LocalizedStringKey {
        switch field {
        case .phone: return "Mobile number"
        case .image: return "Verification image"
        case .sms: return "SMS code"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                Image("PeerDeskMark").resizable().scaledToFit()
                    .frame(width: 28, height: 28).accessibilityHidden(true)
                Text("Sign in to PeerDesk").font(.headline).accessibilityAddTraits(.isHeader)
            }
            if let prompt {
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
                    : AnyLayout(HStackLayout(spacing: 8))
                layout {
                    Text(verbatim: "+86 \(prompt.phone.prefix(3)) •••• \(prompt.phone.suffix(4))")
                        .font(.subheadline).monospacedDigit().foregroundStyle(Color.peerMuted)
                        .privacySensitive().frame(maxWidth: .infinity, alignment: .leading)
                    Button("Change number", action: changeNumber)
                        .font(.subheadline).frame(minHeight: 44).layoutPriority(1)
                }
            }
            Text(caption).font(.subheadline.weight(.medium)).accessibilityHidden(true)
            let compact = height == .compact && typeSize < .xxLarge
            let row = compact ? AnyLayout(HStackLayout(alignment: .top, spacing: 12))
                : AnyLayout(VStackLayout(alignment: .leading, spacing: 16))
            row {
                VStack(alignment: .leading, spacing: 8) {
                    fieldRow
                    hint
                }
                Button(action: submit) {
                    HStack(spacing: 8) {
                        if waiting || account.busy { ProgressView().controlSize(.small) }
                        Text(compact && field == .image ? LocalizedStringKey("Send SMS") : action)
                            .font(.body.weight(.semibold))
                    }.frame(maxWidth: compact ? nil : .infinity, minHeight: 38)
                }
                .buttonStyle(PeerActionStyle()).disabled(!ready)
                .accessibilityLabel(Text(action))
                .accessibilityIdentifier("account.sms.submit")
                .layoutPriority(1)
            }
        }
        .tint(Color.peerAction)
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

    // Keep the same text field when the timer ticks or the image is refreshed.
    private var fieldRow: some View {
        let stacked = typeSize >= .xxLarge
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                if field == .phone {
                    Text(verbatim: "+86").monospacedDigit().fixedSize()
                    Rectangle().fill(Color.peerLine).frame(width: 1, height: 18)
                }
                input.font(.body.monospacedDigit()).accessibilityLabel(Text(caption))
                    .frame(maxWidth: .infinity, minHeight: 44)
                if !stacked { accessory }
            }
            .padding(.leading, 12)
            .padding(.trailing, stacked || field == .phone ? 12 : 4)
            .frame(minHeight: 52)
            .inputSurface(focused: focus == field, warning: warning != nil)
            if stacked { accessory }
        }
    }

    @ViewBuilder private var accessory: some View {
        if let prompt, prompt.image != nil {
            Button {
                if let request = try? SMSRequest.refresh(prompt) { send(request) }
            } label: {
                HStack(spacing: 4) {
                    if let picture, remaining > 0 {
                        let image = Image(uiImage: picture).resizable().scaledToFit().frame(width: 96, height: 36)
                        if scheme == .dark {
                            image.colorInvert().hueRotation(.degrees(180)).contrast(0.76)
                        } else {
                            image
                        }
                    } else {
                        Text("New image").font(.footnote)
                    }
                    Image(systemName: "arrow.clockwise").font(.subheadline)
                }
                .padding(.horizontal, 8).frame(minHeight: 44)
                .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
            }
            .accessibilityLabel("New image")
        } else if let prompt, prompt.sms != nil {
            Group {
                if remaining > 0 {
                    Text(String(format: String(localized: "Resend in %lld s"), remaining))
                        .monospacedDigit().foregroundStyle(Color.peerMuted)
                } else {
                    Button("Resend") {
                        if let request = try? SMSRequest.send(prompt.phone) { send(request) }
                    }
                }
            }
            .font(.footnote).padding(.horizontal, 8).frame(minHeight: 44)
        }
    }

    @ViewBuilder private var hint: some View {
        if let warning {
            Text(warning).font(.footnote).foregroundStyle(Color.peerWarning)
                .accessibilityIdentifier("account.sms.warning")
        } else if field == .image {
            Text("Case insensitive. Verify to send the SMS.").font(.footnote).foregroundStyle(Color.peerMuted)
        } else if field == .sms {
            Text("The 6-digit code is valid for 5 minutes.").font(.footnote).foregroundStyle(Color.peerMuted)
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
            TextField("11-digit mobile number", text: Binding(get: { phone }, set: { new in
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
        guard account.destination == .official, !waiting, !account.busy else { return }
        waiting = true
        active = true
        error = nil
        focus = nil
        account.clearSignInMessage()
        Task { @MainActor in
            defer { waiting = false; active = prompt != nil }
            guard account.destination == .official, !Task.isCancelled else { return }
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
                guard account.destination == .official, !Task.isCancelled else { return }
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
                self.error = request.refreshOnly ? String(localized: "Image unavailable. Request a new one.")
                    : String(localized: "Check the number or try again in a minute.")
            }
        }
    }
}
