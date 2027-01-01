// An unknown or older revision cannot opt someone into networking.
enum PrivacyChoice: String {
    static let key = "privacy.choice"
    case undecided = ""
    case declined = "declined-v1"
    case accepted = "accepted-v1"

    init(stored: String?) { self = PrivacyChoice(rawValue: stored ?? "") ?? .undecided }

    var allowsServices: Bool { self == .accepted }
    var needsDecision: Bool { self == .undecided }
}
