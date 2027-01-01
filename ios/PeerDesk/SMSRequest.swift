import Foundation

private enum SMSInputError: Error { case invalid }

struct SMSChallenge: Decodable {
    let challenge: String

    static func validPhone(_ phone: String) -> Bool {
        phone.utf8.count == 11 && phone.hasPrefix("1") && (phone.utf8.dropFirst().first ?? 0) >= 51 &&
            phone.utf8.allSatisfy { (48...57).contains($0) }
    }
    static func validCode(_ code: String) -> Bool {
        code.utf8.count == 6 && code.utf8.allSatisfy { (48...57).contains($0) }
    }
}

struct VerificationImage {
    let id: String
    let png: Data
    let incorrect: Bool
    let expiresIn: Int

    static func valid(_ answer: String) -> Bool {
        answer.utf8.count == 5 && answer.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber) }
    }
}

enum SMSReply: Decodable {
    case sent(SMSChallenge)
    case image(VerificationImage)

    private enum Key: String, CodingKey {
        case captcha_required, captcha_id, captcha_png, captcha_error, expires_in, challenge
    }

    init(from decoder: Decoder) throws {
        let json = try decoder.container(keyedBy: Key.self)
        if try json.decodeIfPresent(Bool.self, forKey: .captcha_required) == true {
            let id = try json.decode(String.self, forKey: .captcha_id)
            let seconds = try json.decode(Int.self, forKey: .expires_in)
            let encoded = try json.decode(String.self, forKey: .captcha_png)
            // Bound both file size and PNG dimensions before decoding on the device.
            let header: [UInt8] = [137,80,78,71,13,10,26,10, 0,0,0,13, 73,72,68,82, 0,0,0,190, 0,0,0,64]
            guard !json.contains(.challenge), !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  (1...120).contains(seconds), encoded.utf8.count <= 128 * 1024,
                  let png = Data(base64Encoded: encoded), png.count > 32, png.starts(with: header)
            else { throw SMSInputError.invalid }
            self = .image(VerificationImage(id: id, png: png,
                incorrect: try json.decode(Bool.self, forKey: .captcha_error), expiresIn: seconds))
        } else {
            let challenge = try SMSChallenge(from: decoder)
            guard !challenge.challenge.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw SMSInputError.invalid
            }
            self = .sent(challenge)
        }
    }
}

struct SMSPrompt {
    let phone: String
    let reply: SMSReply
    let deadline: TimeInterval

    var sms: SMSChallenge? { if case .sent(let sms) = reply { return sms }; return nil }
    var image: VerificationImage? { if case .image(let image) = reply { return image }; return nil }
    func remaining(_ now: TimeInterval) -> Int { max(0, Int(ceil(deadline - now))) }
}

struct SMSRequest {
    let phone: String
    private let image: VerificationImage?
    private let code: String?

    var refreshOnly: Bool { image != nil && code == nil }

    static func normalizedPhone(_ raw: String) -> String? {
        var digits = raw.filter { !$0.isWhitespace && $0 != "-" }
        if digits.hasPrefix("+86") { digits.removeFirst(3) }
        guard digits.utf8.count <= 11, digits.utf8.allSatisfy({ (48...57).contains($0) }) else { return nil }
        return digits
    }

    static func send(_ phone: String) throws -> Self {
        guard SMSChallenge.validPhone(phone) else { throw SMSInputError.invalid }
        return Self(phone: phone, image: nil, code: nil)
    }

    static func refresh(_ prompt: SMSPrompt) throws -> Self {
        guard let image = prompt.image else { throw SMSInputError.invalid }
        return Self(phone: prompt.phone, image: image, code: nil)
    }

    static func answer(_ prompt: SMSPrompt, _ code: String) throws -> Self {
        guard let image = prompt.image, VerificationImage.valid(code) else { throw SMSInputError.invalid }
        return Self(phone: prompt.phone, image: image, code: code)
    }

    var body: [String: Any] {
        var json: [String: Any] = ["phone": phone]
        if refreshOnly { json["captcha_refresh"] = true }
        if let image, let code {
            json["captcha_id"] = image.id
            json["captcha_answer"] = code
        }
        return json
    }

    func receive(_ reply: SMSReply, now: TimeInterval) throws -> SMSPrompt {
        switch reply {
        case .sent:
            guard !refreshOnly else { throw SMSInputError.invalid }
            return SMSPrompt(phone: phone, reply: reply, deadline: now + 10)
        case .image(let image):
            return SMSPrompt(phone: phone, reply: reply, deadline: now + Double(image.expiresIn))
        }
    }
}
